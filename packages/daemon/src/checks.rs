//! Checks (`sambl_wire::Check`): long test runs the daemon does itself, so no
//! agent sits idle in a `sleep; tail` loop while they run (the final verify
//! worker of run-29635 was idle 22 of 24 hours).
//!
//! A check runs a list of commands one after another in a checkout, through
//! the platform shell, on a thread of its own outside the daemon lock
//! (inline for direct callers, as `setup` does). Each command's process tree
//! runs in a memory job capped like a pane's (`memory`) and in a
//! kill-on-close job, so a timeout, a cancel or the daemon's exit kills it.
//! The time limit is the testing budget times the plan's over-budget
//! multiple: the point where an attempt counts as over budget. Output goes to
//! `<data dir>/check-logs/<check id>.log`; `CheckStarted` and
//! `CheckFinished` journal it, and a restart ends a running check as
//! `interrupted`. Each command's `VERIFY_OUT` is a folder of its own outside
//! the checkout (`CheckJob::out_dir`), and `checkout_guard` restores or
//! names what the commands changed in the checkout anyway.
//!
//! Checks take turns on the heavy-job slots (`max_heavy_jobs`) and a check
//! host's remote slots: one started while they are taken waits in a queue.
//! A started check keeps its slot from its first command to its last, so it
//! never waits behind newer checks (booking's check-370960 waited 56 min
//! for 17 min of work while it gave its slot up after every command). Only
//! when its next command runs in the other pool (here or on the check host)
//! does it give its slot up, and it queues there ahead of every check that
//! has not started yet. Its time limit counts only the time it runs.
//!
//! Three kinds use it:
//! - `sambl check run` for a worker's attempt: its level's test commands (or
//!   the ones it gives) in its checkout; the CLI blocks with progress lines.
//! - The "Verify plan" stage the daemon adds at the end of a plan whose final
//!   verification runs before landing (`Stage::auto_added`): it merges the
//!   base into the plan branch in the plan worktree, then runs the final
//!   verification's commands. All pass: the stage is done with no agent. A
//!   conflict or a failure: an agent starts with the failing check in its
//!   brief (`verify_failure_brief`). When the plan branch gets commits after
//!   it passed, it is queued again, last (`requeue_stale_verification`), and
//!   the landing preview says how far behind the tip it is.
//! - After landing, when final verification runs after landing: the landed
//!   base in checkouts of its own, in the background. A failure raises an
//!   `after-landing-check` item; the user picks where the fix stage goes
//!   (`CheckProposeFix`). Nothing is ever reverted.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sambl_natives::memory::MemoryJob;
use sambl_wire::*;

use crate::awake::{self, AwakeClock, Deadline, Spent, Stopwatch};
use crate::check_base::{self, Base, BaseRef};
use crate::check_host;
use crate::check_inputs;
use crate::checkout_guard::{self, Guard};
use crate::memory::{LightBy, START_MEMORY_WAIT};
use crate::warm_build::{self, Warm};
use crate::{multirepo, setup, verify_reuse, worktrees, Daemon, DaemonError};

/// How often a running command is checked for its exit, timeout or stop.
const POLL: Duration = Duration::from_millis(100);

/// Log characters kept on the check record.
const TAIL_CHARS: usize = 2500;

/// Log bytes `CheckLog` returns by default, and at most.
const LOG_READ_DEFAULT: u64 = 64 * 1024;
const LOG_READ_MAX: u64 = 1024 * 1024;

/// Most commands a worker may give one check, and their longest.
const GIVEN_COMMANDS_MAX: usize = 30;
const GIVEN_COMMAND_CHARS: usize = 2000;

/// How `CheckRemote::fallback` starts when a `--where remote` check failed
/// rather than run a command here: nothing of it ran on this PC.
pub(crate) const WHERE_REMOTE_REFUSED: &str = "--where remote: ";

/// A step's progress, shared with its thread.
#[derive(Default)]
struct Progress {
    step: AtomicUsize,
    /// Epoch ms the running step started.
    step_started: AtomicU64,
}

/// A queue of slots checks take turns on: this PC's heavy-job slots, or a
/// check host's remote slots.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Pool {
    Local,
    /// A check host, by `check_host::host_id`.
    Host(String),
    /// This PC without a heavy-job slot: a light check, whose every command
    /// that runs here is light (`Daemon::step_light`: marked `[sambl
    /// light]`, or expected to commit at most `memory::LIGHT_COMMAND_PEAK`).
    /// No limit: its queue waits only for memory at the commit floor
    /// (`Daemon::start_light_checks`), and a reserve holds it too.
    Light,
}

impl Pool {
    /// Its commands run on this PC, so it waits for memory here too.
    fn is_here(&self) -> bool {
        !matches!(self, Pool::Host(_))
    }
}

/// Why a check of `steps` takes no heavy-job slot, for people
/// (`Check::no_slot`): every command that runs here is light (`light`, by
/// step: why, else `None`). Either all its commands that run are light and
/// run here, or (check host) those that stay here are light and the rest
/// run on the host. `None` when one that runs here is not light (a setup
/// step is light only by its expected peak), or nothing runs here.
fn light_only(steps: &[CheckCommand], light: &[Option<LightBy>]) -> Option<String> {
    let runs =
        |step: &CheckCommand| step.kind != CheckStepKind::Merge && step.unchanged_since.is_none();
    let here: Vec<Option<LightBy>> = steps
        .iter()
        .zip(light.iter().copied().chain(std::iter::repeat(None)))
        .filter(|(step, _)| runs(step) && !step.remote)
        .map(|(_, by)| by)
        .collect();
    let remote = steps
        .iter()
        .filter(|step| runs(step) && step.remote)
        .count();
    if here.is_empty() || here.iter().any(Option::is_none) {
        return None;
    }
    let marked = here.iter().filter(|by| **by == Some(LightBy::Mark)).count();
    let peak = format!(
        "expected to commit at most {}",
        crate::memory::size(crate::memory::LIGHT_COMMAND_PEAK)
    );
    let tag = match marked {
        0 => peak,
        all if all == here.len() => "[sambl light]".to_string(),
        _ => format!("[sambl light] or {peak}"),
    };
    if remote > 0 {
        let what = match here.len() {
            1 => "its one command that runs here is light".to_string(),
            count => format!("its {count} commands that run here are all light"),
        };
        return Some(format!(
            "{what} ({tag}): here it takes no heavy-job slot and only waits for memory; the other {remote} run on the check host in its slot"
        ));
    }
    let reused = steps
        .iter()
        .filter(|step| step.kind == CheckStepKind::Test && step.unchanged_since.is_some())
        .count();
    let what = match here.len() {
        1 => "its one command that runs is light".to_string(),
        count => format!("its {count} commands that run are all light"),
    };
    let others = match reused {
        0 => String::new(),
        1 => " (the other is unchanged since an earlier pass)".to_string(),
        count => format!(" (the other {count} are unchanged since an earlier pass)"),
    };
    Some(format!(
        "{what}{others} ({tag}): it takes no heavy-job slot and only waits for memory"
    ))
}

/// The pool a step of a check whose commands here take `here` runs in on
/// this PC: a remote step run here after a fallback is not light, so it
/// queues for the heavy-job slot.
fn local_pool(here: &Pool, step: &CheckCommand) -> Pool {
    if *here == Pool::Light && !step.remote {
        Pool::Light
    } else {
        Pool::Local
    }
}

/// What the daemon and the check threads share about the slot queues.
#[derive(Default)]
struct Turns {
    /// Checks that gave their slot up because their next command runs in
    /// another pool, and that pool, for `pump_heavy_jobs`.
    yielded: Mutex<Vec<(String, Pool)>>,
    /// Checks whose command just failed here, with how often each was
    /// retried for memory already and whether this command was:
    /// `pump_heavy_jobs` answers in `oom_answers` whether the machine's
    /// memory was the cause (`memory::env_oom`), so the check waits for
    /// memory and runs it again, or fails for the environment.
    oom_asks: Mutex<Vec<(String, u32, bool)>>,
    oom_answers: Mutex<HashMap<String, crate::memory::OomAnswer>>,
    /// Checks about to run a command here (by step index) that needs at
    /// least the given bytes (0: its estimate): `pump_heavy_jobs` answers
    /// in `memory_answers` whether it fits now (`None`) or why it waits.
    memory_asks: Mutex<Vec<(String, usize, u64)>>,
    memory_answers: Mutex<HashMap<String, Option<String>>>,
    /// Checks whose remote steps run here after all (`Check::remote`), and
    /// whether the host's key changed, for `pump_heavy_jobs` to journal.
    placed: Mutex<Vec<(String, CheckRemote, bool)>>,
    /// Checks that wait for their check host now, or no longer (`None`),
    /// for `pump_heavy_jobs` to journal (`Check::host_wait`).
    waits: Mutex<Vec<(String, Option<CheckHostWait>)>>,
}

/// Where a check that switches pools waits for a slot of the other one.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    turn: Condvar,
}

impl Gate {
    fn set(&self, open: bool) {
        *self
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = open;
        self.turn.notify_all();
    }

    /// Block until the gate opens or `stop` is set.
    fn wait(&self, stop: &AtomicBool) {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while !*open && !stop.load(Ordering::SeqCst) {
            open = self
                .turn
                .wait_timeout(open, POLL)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }
}

/// What a check thread runs.
struct CheckJob {
    id: String,
    steps: Vec<CheckCommand>,
    timeout: Duration,
    log_path: PathBuf,
    /// The slot queue, when the check may switch pools between commands
    /// (`None` inline: nothing else could take a slot meanwhile).
    turns: Option<Arc<Turns>>,
    /// Where it posts placements (`Turns::placed`), inline too.
    board: Arc<Turns>,
    gate: Arc<Gate>,
    /// The daemon-wide memory budget (`memory`), joined before `memory`.
    budget: Option<Arc<MemoryJob>>,
    memory: Option<Arc<MemoryJob>>,
    /// Checkouts made for the check (repo, path), removed when it ends.
    cleanup: Vec<(PathBuf, PathBuf)>,
    /// Outside any checkout: each command's `VERIFY_OUT` is `<index>` in
    /// it, so e2e scripts leave their screenshots and results there and
    /// not in the checkout. Removed when the check ends.
    out_dir: PathBuf,
    /// What becomes of files the commands change in the checkout; `None`
    /// for checkouts made for the check.
    guard: Option<Guard>,
    stop: Arc<AtomicBool>,
    progress: Arc<Progress>,
    /// The check host its remote steps run on (`CheckCommand::remote`).
    remote: Option<check_host::RemoteJob>,
    /// What its time limit counts (`CheckRunner::awake`).
    awake: AwakeClock,
    /// The no-output watchdog and per-command limit of its commands, here
    /// or remote, resolved from the testing settings; a command's own
    /// (`CheckCommand::limits`) go on top (`step_limits`).
    limits: crate::step_watch::StepLimits,
    /// The pool whose slot it holds when its thread starts.
    pool: Pool,
    /// The pool of its commands that run on this PC: `Pool::Light` for a
    /// light check (`light_only`), else `Pool::Local`.
    here: Pool,
    /// What `Check::remote` says when it starts.
    placed: Option<CheckRemote>,
    /// Its repos' plan bases, resolved when it starts (`check_base`).
    bases: Vec<BaseRef>,
    /// What its commands get as `SAMBL_CHECK_LEVEL`: `Check::level`, else
    /// full (Verify plan and after-landing checks run the full level).
    level: TestLevel,
    /// Its repos' last releases (`SAMBL_RELEASED_<REPO>`).
    released: Vec<check_base::Released>,
    /// A check of a stage attempt: the attempt, and each repo's commit it
    /// started from (`SAMBL_STAGE_BASE_<REPO>`); `None` for the others.
    stage: Option<(String, Vec<Base>)>,
    /// Its repo trees (`Check::trees`), as they were when it started.
    trees: Vec<CheckedTree>,
    /// What its steps that are not run say of their evidence
    /// (`verify_reuse::Decided::evidence`).
    evidence: HashMap<String, String>,
    /// Repos (rel, where the check reads it) whose work trees are hashed
    /// again once it ends: one that moved meanwhile makes its passes no
    /// evidence (`Check::not_reusable`).
    recheck: Vec<(String, PathBuf)>,
    /// Where `recheck` keeps its temporary index.
    tree_scratch: PathBuf,
    /// The warm Rust build its commands run here get (`warm_build`),
    /// resolved when it gets its slot.
    warm: Warm,
}

impl CheckJob {
    /// The no-output watchdog and own limit of `step`.
    fn step_limits(&self, step: &CheckCommand) -> crate::step_watch::StepLimits {
        self.limits.with_own(&step.limits)
    }

    /// The stage base variables of `step` (`SAMBL_STAGE_BASE[_<REPO>]`).
    fn stage_vars(&self, step: &CheckCommand) -> Vec<check_base::BaseVar> {
        match &self.stage {
            Some((_, bases)) => check_base::stage_vars(bases, &step.repo, Path::new(&step.dir)),
            None => Vec::new(),
        }
    }
}

/// How a check thread ended.
struct Outcome {
    status: CheckState,
    failing: Option<String>,
    results: Vec<CheckStepResult>,
    duration: Duration,
    /// What the commands changed in the checkout (`checkout_guard`).
    checkout: Option<String>,
    /// Where it ran (`Check::remote`).
    remote: Option<CheckRemote>,
    /// A remote command hit its memory cap.
    memory_hit: Option<String>,
    /// `Check::not_reusable`.
    not_reusable: Option<String>,
}

struct Finished {
    id: String,
    outcome: Outcome,
}

/// A running check, as the daemon sees it.
struct Live {
    stop: Arc<AtomicBool>,
    progress: Arc<Progress>,
    /// The agent whose attempt started it: a running check is progress.
    agent: Option<String>,
    cancelled_by: Option<String>,
    /// Opened when a check that switches pools gets a slot of the other.
    gate: Arc<Gate>,
}

/// A check waiting for a heavy-job slot: what it runs once it has one.
struct Waiting {
    job: CheckJob,
    memory_limit: u64,
    done: Vec<CheckStepResult>,
}

/// A check in the slot queue.
enum Queued {
    /// Not started: its thread starts once it has a slot.
    New(Box<Waiting>),
    /// Started, and gave its slot up because its next command runs in this
    /// pool: its thread waits at its gate. Granted before any `New`.
    Paused(String),
    /// Started, and lent this PC's slot while its next command waits for
    /// memory (check-409289 held the only one 94 min for that): its thread
    /// keeps asking (`answer_memory_asks`), and `fits` says its memory
    /// fits now, so it waits only for a slot. First in the queue.
    Lent { id: String, fits: bool },
}

impl Queued {
    fn id(&self) -> &str {
        match self {
            Queued::New(waiting) => &waiting.job.id,
            Queued::Paused(id) | Queued::Lent { id, .. } => id,
        }
    }
}

/// What a queued check gets in a round of `pump_heavy_jobs` (`queue_turns`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Turn {
    /// A slot, now.
    Start,
    /// It waits for memory for itself: why.
    Memory(String),
    /// A lent check whose next command still waits for memory: its own
    /// answer says why (`answer_memory_asks`).
    Lent,
    /// Every slot is taken.
    Slot,
    /// The first check waiting for memory holds the reserve.
    Reserve,
}

/// The reserve of a pool's first check waiting for memory (`queue_turns`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reserve<'a> {
    /// Checks that fit pass it (backfill).
    Off,
    /// This check waited past `check_reserve_minutes`: none passes it.
    Of(&'a str),
    /// `check_reserve_minutes` 0: none ever passes a check waiting for memory.
    Always,
}

/// Who of a pool's queue gets a slot this round, in queue order. `queue`
/// holds each check (light ones queue in `Pool::Light`, not here) with `Some(fits)` for a lent one;
/// `free` slots are free; `fits` asks whether a check's memory fits now
/// (`None`) or why it waits, and is asked only of checks a slot could go
/// to. First come, first served, except that a check waiting for memory
/// lets later ones that fit pass it (backfill) until it holds the reserve.
pub(crate) fn queue_turns<E>(
    queue: &[(String, Option<bool>)],
    mut free: usize,
    reserve: Reserve<'_>,
    mut fits: impl FnMut(&str) -> Result<Option<String>, E>,
) -> Result<Vec<Turn>, E> {
    let mut turns = Vec::with_capacity(queue.len());
    // The first check that waits for memory, once seen.
    let mut blocked = false;
    for (id, lent) in queue {
        let reserved = blocked
            && match reserve {
                Reserve::Off => false,
                Reserve::Of(head) => head != id.as_str(),
                Reserve::Always => true,
            };
        let turn = if *lent == Some(false) {
            Turn::Lent
        } else if free == 0 {
            Turn::Slot
        } else if reserved {
            Turn::Reserve
        } else if lent.is_some() {
            Turn::Start
        } else {
            match fits(id)? {
                None => Turn::Start,
                Some(why) => Turn::Memory(why),
            }
        };
        match turn {
            Turn::Start => free -= 1,
            Turn::Memory(_) | Turn::Lent => blocked = true,
            _ => {}
        }
        turns.push(turn);
    }
    Ok(turns)
}

/// A pool's first check waiting for memory, and since when (`Reserve`).
#[derive(Debug, Clone)]
struct Blocked {
    id: String,
    /// Awake ms (`CheckRunner::awake`): what the reserve counts.
    since: u64,
    /// Epoch ms, for people ("reserved since 18:57 UTC").
    at: u64,
}

/// What a waiting reason of the reserve's own check ends with.
const RESERVED: &str = "no new checks pass it";

/// How the waiting reason of a check behind a reserve starts.
const RESERVE_WAIT: &str = "waiting: the reserve of";

/// The memory wait `why` of the reserve's own check, reserved since
/// epoch ms `at`: "waiting: memory, 5.1 GiB free, 5.3 GiB needed (…); it
/// starts by itself once that is free; reserved since 18:57 UTC, no new
/// checks pass it".
fn reserved_text(why: &str, at: u64) -> String {
    format!(
        "{why}; reserved since {}, {RESERVED}",
        crate::restart_notice::clock_time(at)
    )
}

/// Why a check waits behind `head`'s reserve (since epoch ms `at`).
fn reserve_text(head: &str, at: u64) -> String {
    format!(
        "{RESERVE_WAIT} {head}, which waits for memory: reserved since {}, no new check passes it until it starts",
        crate::restart_notice::clock_time(at)
    )
}

/// One pool's slots.
#[derive(Default)]
struct SlotPool {
    /// Checks holding a slot, oldest first. In memory only: a restart
    /// frees every slot.
    holding: Vec<String>,
    /// Checks waiting for a slot: started (`Paused`) ones first, then new
    /// ones, each first come first served.
    waiting: VecDeque<Queued>,
    /// A host's slots (`CheckHost::slots`); the local pool reads
    /// `GlobalSettings::max_heavy_jobs`.
    slots: u32,
    /// A host's destination ("sambl@1.2.3.4"); empty for the local pool.
    label: String,
    /// Its first check waiting for memory, kept while it is queued.
    blocked: Option<Blocked>,
}

/// Checks in flight.
#[derive(Default)]
pub(crate) struct CheckRunner {
    live: HashMap<String, Live>,
    /// What each check that runs commands on this PC is expected to
    /// commit (its heaviest command's estimate), for its memory gate;
    /// `None` = it never waits for memory.
    estimates: HashMap<String, Option<u64>>,
    /// Light checks (`light_only`, `Pool::Light`): they take no heavy-job
    /// slot, wait only for the commit floor plus their small estimate, and
    /// their jobs keep their caps instead of a heavy share.
    light: std::collections::HashSet<String>,
    /// Filled by the check threads, drained by `apply_check_results`.
    finished: Arc<Mutex<Vec<Finished>>>,
    /// The heavy-job slots of this PC (`GlobalSettings::max_heavy_jobs`)
    /// and each check host's own.
    pools: std::collections::BTreeMap<Pool, SlotPool>,
    turns: Arc<Turns>,
    /// What the daemon knows about check hosts, shared with the threads.
    pub(crate) hosts: Arc<check_host::HostStates>,
    /// Tests: the ssh program (the fake), instead of `SAMBL_SSH`.
    pub(crate) ssh: Option<PathBuf>,
    /// Tests: the Scaleway API (the fake), instead of
    /// `SAMBL_SCALEWAY_API_URL`.
    pub(crate) scaleway_api: Option<String>,
    /// Tests: how often a booting host is probed.
    pub(crate) boot_poll: Option<Duration>,
    /// Tests: how often a check waiting for its host probes it.
    pub(crate) wait_poll: Option<Duration>,
    /// Tests: how long a remote step tries to reach its host again
    /// (`check_host::RECONNECT_FOR`), and its first wait.
    pub(crate) reconnect_for: Option<Duration>,
    pub(crate) reconnect_poll: Option<Duration>,
    /// When the maintenance thread last looked at check host power.
    pub(crate) power_round_at: Option<Instant>,
    /// When the maintenance thread looks for a check host trim again
    /// (`check_host::trim`).
    pub(crate) trim_at: Option<Instant>,
    /// Plans whose next Verify plan check the user asked to run in full
    /// (`CheckRerun` with `full`); the check records it
    /// (`Check::full_requested`).
    pub(crate) full_requested: std::collections::HashSet<RunId>,
    /// The clock check and setup time limits count: awake time, so a
    /// sleeping PC does not time them out (tests replace it).
    pub(crate) awake: AwakeClock,
    /// Tests: a check command's no-output watchdog and own limit instead
    /// of the testing settings' (scaled down to seconds); a command's own
    /// limits still go on top.
    pub(crate) step_limits: Option<crate::step_watch::StepLimits>,
    /// The passes later checks may reuse (`verify_reuse`).
    pub(crate) passes: verify_reuse::PassIndex,
    /// A stage check's work trees, hashed outside the lock for the
    /// `CheckStart` being handled (`Daemon::set_check_trees`).
    staged_trees: Option<CheckTrees>,
}

impl CheckRunner {
    pub(crate) fn ssh_override(&self) -> Option<&Path> {
        self.ssh.as_deref()
    }

    fn pool(&mut self, pool: &Pool) -> &mut SlotPool {
        self.pools.entry(pool.clone()).or_default()
    }

    fn is_waiting(&self, id: &str) -> bool {
        self.pools
            .values()
            .any(|pool| pool.waiting.iter().any(|queued| queued.id() == id))
    }

    /// Stop every running check (the daemon is going away).
    pub(crate) fn stop_all(&self) {
        for live in self.live.values() {
            live.stop.store(true, Ordering::SeqCst);
        }
    }

    /// Whether a check started by `agent` is running (or waits for a slot).
    pub(crate) fn busy_agent(&self, agent: &str) -> bool {
        self.live
            .values()
            .any(|live| live.agent.as_deref() == Some(agent))
    }

    /// A check holding or waiting for a slot of check host `host_id`
    /// ("check-12 runs there"): the host must stay on.
    pub(crate) fn host_user(&self, host_id: &str) -> Option<String> {
        let pool = self.pools.get(&Pool::Host(host_id.to_string()))?;
        if let Some(id) = pool.holding.first() {
            return Some(format!("{id} runs there"));
        }
        pool.waiting
            .front()
            .map(|queued| format!("{} waits for it", queued.id()))
    }

    /// Whether any check runs its commands on this PC (the memory gate:
    /// remote commands hold no memory here), light ones included.
    pub(crate) fn running_any(&self) -> bool {
        [Pool::Local, Pool::Light].iter().any(|here| {
            self.pools
                .get(here)
                .is_some_and(|pool| !pool.holding.is_empty())
        })
    }

    /// Whether another check may take a slot of `pool`; `max_local` is the
    /// local limit (0 = none).
    fn slot_free(&self, pool: &Pool, max_local: u32) -> bool {
        self.free_slots(pool, max_local) > 0
    }

    /// How many more checks may take a slot of `pool` (`usize::MAX`: no
    /// limit).
    fn free_slots(&self, pool: &Pool, max_local: u32) -> usize {
        let Some(slots) = self.pools.get(pool) else {
            return usize::MAX;
        };
        let max = match pool {
            Pool::Local => max_local,
            Pool::Host(_) => slots.slots.max(1),
            Pool::Light => 0,
        };
        if max == 0 {
            return usize::MAX;
        }
        (max as usize).saturating_sub(slots.holding.len())
    }

    /// Whether `pump_heavy_jobs` has work: a queue, a check that just
    /// switched pools, or a placement to journal.
    fn has_turns(&self) -> bool {
        self.pools.values().any(|pool| !pool.waiting.is_empty())
            || !self
                .turns
                .oom_asks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
            || !self
                .turns
                .memory_asks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
            || !self
                .turns
                .yielded
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
            || !self
                .turns
                .placed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
            || !self
                .turns
                .waits
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
    }
}

/// Add a line to a check's log.
fn append_log(path: &Path, line: &str) {
    if let Ok(mut log) = std::fs::OpenOptions::new().append(true).open(path) {
        let _ = writeln!(log, "{line}");
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Where a check's remote steps stand.
enum Remote {
    /// The workspace has no check host, or no step goes there.
    None,
    /// Not synced yet: the first remote step makes sure the host is up and
    /// syncs the checkout.
    #[cfg(sambl_check_host)]
    Pending(check_host::RemoteJob),
    #[cfg(sambl_check_host)]
    Ready {
        job: check_host::RemoteJob,
        synced: Vec<check_host::sync::SyncedRepo>,
        memory_mb: u64,
        _claim: check_host::CheckoutClaim,
    },
    /// The host cannot be used: its steps run here.
    #[cfg(sambl_check_host)]
    Here(check_host::RemoteJob),
}

impl Remote {
    #[cfg(sambl_check_host)]
    fn job(&self) -> Option<&check_host::RemoteJob> {
        match self {
            Remote::None => None,
            Remote::Pending(job) | Remote::Here(job) | Remote::Ready { job, .. } => Some(job),
        }
    }

    /// Synced to the host: its steps run there.
    fn is_ready(&self) -> bool {
        #[cfg(sambl_check_host)]
        return matches!(self, Remote::Ready { .. });
        #[cfg(not(sambl_check_host))]
        return false;
    }

    /// The setup command of `repo` for this PC when its remote setup step
    /// runs here: `Some(None)` = none (only the host's checkout needs one);
    /// `None` = the check has no check host.
    fn local_setup(&self, repo: &str) -> Option<Option<String>> {
        #[cfg(sambl_check_host)]
        return self
            .job()
            .map(|job| job.local_setup.get(repo).cloned().flatten());
        #[cfg(not(sambl_check_host))]
        {
            let _ = repo;
            None
        }
    }
}

/// Make sure `job`'s host is up and sync the checkout there. `Err` = why
/// the host cannot be used (and whether its key changed).
#[cfg(sambl_check_host)]
fn connect(
    job: check_host::RemoteJob,
    check_id: &str,
    stop: &AtomicBool,
    log: &mut std::fs::File,
    again: bool,
) -> Result<Remote, Box<(check_host::RemoteJob, check_host::Unusable)>> {
    let target = &job.target;
    let unusable = |reason: String| check_host::Unusable {
        reason,
        key_changed: false,
    };
    let asker = check_host::power::PowerAsk {
        workspace_id: job.workspace_id.clone(),
        run_id: job.run_id.clone(),
        check_id: check_id.to_string(),
    };
    let probe = match job.states.ensure_up(target, Some(&asker), stop, log, again) {
        Ok(probe) => probe,
        Err(why) => return Err(Box::new((job, why))),
    };
    let Some(claim) = job.states.claim(target, &job.key, stop) else {
        return Err(Box::new((job, unusable("cancelled".into()))));
    };
    let started = Instant::now();
    match check_host::sync::sync(target, check_id, &job.key, job.local.as_deref(), &job.repos) {
        Ok(synced) => {
            for repo in &synced {
                let _ = writeln!(
                    log,
                    "# {} at {} synced to {} (the work tree as a commit: uncommitted and untracked files included)",
                    if repo.rel.is_empty() {
                        "the checkout"
                    } else {
                        &repo.rel
                    },
                    &repo.commit[..repo.commit.len().min(12)],
                    target.destination
                );
            }
            let _ = writeln!(log, "# sync took {}", setup::human(started.elapsed()));
            let memory_mb = target.memory_mb(&probe);
            Ok(Remote::Ready {
                job,
                synced,
                memory_mb,
                _claim: claim,
            })
        }
        Err(error) => {
            job.states.mark_down(&target.host_id, &error);
            let reason = format!("syncing to {} failed: {error}", target.destination);
            Err(Box::new((job, unusable(reason))))
        }
    }
}

/// Run `job` to the end. Blocking.
fn run_job(job: &CheckJob) -> Outcome {
    // Wall time for the log and the record; awake time for the limit.
    let started = awake::stopwatch(&job.awake);
    // Time spent waiting for a slot again: not run time.
    let mut paused = Spent::default();
    // The part of it spent waiting for the check host (fallback wait).
    let mut host_waited = Spent::default();
    let mut results = Vec::new();
    let log = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&job.log_path);
    let mut log = match log {
        Ok(log) => log,
        Err(error) => {
            return Outcome {
                status: CheckState::Fail,
                failing: Some(format!("open {}: {error}", job.log_path.display())),
                results,
                duration: started.elapsed(),
                checkout: None,
                remote: None,
                memory_hit: None,
                not_reusable: None,
            }
        }
    };
    let mut status = CheckState::Pass;
    let mut failing = None;
    let mut placed = job.placed.clone();
    let mut memory_hit = None;
    #[cfg_attr(not(sambl_check_host), allow(unused_mut))]
    let mut remote = match &job.remote {
        #[cfg(sambl_check_host)]
        Some(remote) => Remote::Pending(remote.clone()),
        #[cfg(not(sambl_check_host))]
        Some(remote) => match *remote {},
        None => Remote::None,
    };
    // The checkouts as they are before any command runs (after the Verify
    // step's merge, which is HEAD from now on).
    let before = job.guard.map(|guard| {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for step in &job.steps {
            let dir = PathBuf::from(&step.dir);
            if step.kind != CheckStepKind::Merge && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        (guard, checkout_guard::snapshot(&dirs))
    });
    // Each repo's plan base, for the commands run here: the merge-base of
    // its HEAD (after the Verify step's merge) and the plan's base branch.
    let (local_bases, notes) = check_base::resolve(&job.bases, |_| Some("HEAD".into()));
    let _ = write!(
        log,
        "{}",
        check_base::describe(&job.bases, &local_bases, &notes)
    );
    let _ = write!(log, "{}", check_base::describe_level(job.level.as_str()));
    let _ = write!(log, "{}", check_base::describe_released(&job.released));
    if let Some((attempt, bases)) = &job.stage {
        let _ = write!(log, "{}", check_base::describe_stage(bases, attempt));
    }
    // Only where cargo could use it: a command run here that names cargo.
    if job.steps.iter().any(|step| {
        step.kind != CheckStepKind::Merge
            && step.unchanged_since.is_none()
            && !step.remote
            && step.command.contains("cargo")
    }) {
        let _ = write!(log, "{}", job.warm.describe());
    }
    // The same for the commits synced to the check host.
    let mut remote_bases: Vec<Base> = Vec::new();
    let total = job
        .steps
        .iter()
        .filter(|step| step.kind != CheckStepKind::Merge)
        .count();
    let mut ran = 0;
    let mut oom_retries = 0;
    // Awake time spent waiting for memory between commands: at most the
    // check's time limit (`wait_for_memory`).
    let mut memory_waited = Duration::ZERO;
    // The slot was given with memory for the check's heaviest command:
    // its first command here starts without asking again.
    let mut admitted = true;
    let mut pool = job.pool.clone();
    // A step to run again: here, after its host could not be reached.
    let redo = std::cell::Cell::new(None::<usize>);
    let mut next = 0;
    let order = std::iter::from_fn(|| {
        redo.take().or_else(|| {
            next += 1;
            (next <= job.steps.len()).then_some(next - 1)
        })
    });
    'steps: for index in order {
        let step = &job.steps[index];
        if step.kind == CheckStepKind::Merge {
            continue;
        }
        // An earlier pass stands for it: no slot, no host, no process.
        if let Some(since) = &step.unchanged_since {
            let detail = verify_reuse::detail(step, since, &job.evidence);
            let _ = writeln!(
                log,
                "\n$ {}\n# in {}\n# not run: {detail}",
                step.command, step.dir
            );
            results.push(CheckStepResult {
                index: index as u32,
                status: CheckState::Pass,
                duration_ms: 0,
                detail: Some(detail),
                host: None,
                peak_commit: None,
            });
            continue;
        }
        // The first remote step: the host up and the checkout synced, or
        // the remote steps run here, or (fallback wait) the check waits
        // until the host answers.
        #[cfg(sambl_check_host)]
        if step.remote && matches!(remote, Remote::Pending(_)) && !job.stop.load(Ordering::SeqCst) {
            if let Remote::Pending(pending) = std::mem::replace(&mut remote, Remote::None) {
                // Waiting for the host holds its slot, not this PC's.
                if pending.wait {
                    let host_pool = Pool::Host(pending.target.host_id.clone());
                    if let Some(turns) = job.turns.as_deref() {
                        if pool != host_pool {
                            paused += give_turn(job, turns, &mut log, ran, total, &host_pool);
                            pool = host_pool;
                        }
                    }
                }
                let mut attempt = connect(pending, &job.id, &job.stop, &mut log, false);
                // Since when it waits, and the reason it last showed.
                let mut waiting: Option<(Stopwatch, String)> = None;
                let mut key_told = false;
                remote = loop {
                    let failed = match attempt {
                        Ok(ready) => {
                            if let Some((since, _)) = &waiting {
                                let waited = since.spent();
                                paused += waited;
                                host_waited += waited;
                                let _ = writeln!(
                                    log,
                                    "# the check host answers after {} of waiting: carrying on there",
                                    setup::human(waited.wall)
                                );
                                job.board
                                    .waits
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .push((job.id.clone(), None));
                            }
                            break ready;
                        }
                        Err(failed) => failed,
                    };
                    let (pending, why) = *failed;
                    if pending.wait && !job.stop.load(Ordering::SeqCst) {
                        let target = &pending.target;
                        if why.key_changed && !key_told {
                            key_told = true;
                            job.board
                                .placed
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .push((
                                    job.id.clone(),
                                    CheckRemote {
                                        host: target.destination.clone(),
                                        fallback: None,
                                    },
                                    true,
                                ));
                        }
                        if waiting
                            .as_ref()
                            .is_none_or(|(_, shown)| *shown != why.reason)
                        {
                            let _ = writeln!(
                                log,
                                "\n# {}; the host's fallback is wait: this check waits for it, probing it every {}; its time limit does not run meanwhile",
                                why.reason,
                                setup::human(target.wait_poll)
                            );
                            let down_since = pending
                                .states
                                .down_since(&target.host_id)
                                .unwrap_or_else(now_ms);
                            job.board
                                .waits
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .push((
                                    job.id.clone(),
                                    Some(CheckHostWait {
                                        host: target.destination.clone(),
                                        reason: why.reason.clone(),
                                        down_since: down_since.to_string(),
                                        probe_every_secs: target.wait_poll.as_secs(),
                                    }),
                                ));
                            let since = match waiting.take() {
                                Some((since, _)) => since,
                                None => awake::stopwatch(&job.awake),
                            };
                            waiting = Some((since, why.reason.clone()));
                        }
                        // Until the next probe, or another check found it up.
                        let next = Instant::now() + target.wait_poll;
                        while Instant::now() < next
                            && !job.stop.load(Ordering::SeqCst)
                            && !pending.states.is_up(&target.host_id)
                        {
                            std::thread::sleep(POLL);
                        }
                        if !job.stop.load(Ordering::SeqCst) {
                            attempt = connect(pending, &job.id, &job.stop, &mut log, true);
                            continue;
                        }
                    }
                    if pending.wait && job.stop.load(Ordering::SeqCst) {
                        if let Some((since, _)) = &waiting {
                            let waited = since.spent();
                            paused += waited;
                            host_waited += waited;
                        }
                        let _ = writeln!(log, "\n# cancelled while waiting for the check host");
                        results.push(CheckStepResult {
                            index: index as u32,
                            status: CheckState::Cancelled,
                            duration_ms: 0,
                            detail: Some("cancelled while waiting for the check host".into()),
                            host: None,
                            peak_commit: None,
                        });
                        status = CheckState::Cancelled;
                        break 'steps;
                    }
                    let strict = pending.place == CheckWhere::Remote;
                    let _ = writeln!(
                        log,
                        "\n# {}; {}",
                        why.reason,
                        if strict {
                            "--where remote: the check fails instead of running here"
                        } else {
                            "the commands placed there run here"
                        }
                    );
                    let record = CheckRemote {
                        host: pending.target.destination.clone(),
                        fallback: Some(if strict {
                            format!(
                                "{WHERE_REMOTE_REFUSED}{}; nothing ran on this PC",
                                why.reason
                            )
                        } else {
                            format!("{}: ran here", why.reason)
                        }),
                    };
                    placed = Some(record.clone());
                    job.board
                        .placed
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push((job.id.clone(), record, why.key_changed));
                    if strict {
                        results.push(CheckStepResult {
                            index: index as u32,
                            status: CheckState::Fail,
                            duration_ms: 0,
                            detail: Some(why.reason.clone()),
                            host: Some(pending.target.destination.clone()),
                            peak_commit: None,
                        });
                        status = CheckState::Fail;
                        failing = Some(step.command.clone());
                        break 'steps;
                    }
                    break Remote::Here(pending);
                };
                if let Remote::Ready { synced, .. } = &remote {
                    let (bases, notes) = check_base::resolve(&job.bases, |base| {
                        synced
                            .iter()
                            .find(|repo| repo.rel == base.repo)
                            .map(|repo| repo.commit.clone())
                    });
                    // Only what differs from the bases logged above.
                    if bases != local_bases || !notes.is_empty() {
                        let _ = write!(
                            log,
                            "# on the check host:\n{}",
                            check_base::describe(&job.bases, &bases, &notes)
                        );
                    }
                    remote_bases = bases;
                }
            }
        }
        let on_host = step.remote && remote.is_ready();
        let want = match (&remote, on_host) {
            #[cfg(sambl_check_host)]
            (Remote::Ready { job: remote, .. }, true) => Pool::Host(remote.target.host_id.clone()),
            _ => local_pool(&job.here, step),
        };
        // It keeps its slot until its last command; only a command in the
        // other pool makes it give the slot up (and queue there first).
        if let Some(turns) = job.turns.as_deref() {
            if !job.stop.load(Ordering::SeqCst) && want != pool {
                paused += give_turn(job, turns, &mut log, ran, total, &want);
                // A local slot is given only with memory for the check.
                admitted = want == Pool::Local;
                pool = want;
            }
        }
        // Each command run here waits for memory for itself, not only the
        // check's first: what was free when the check started may be gone.
        let skipped_here = !on_host
            && step.remote
            && step.kind == CheckStepKind::Setup
            && remote
                .local_setup(&step.repo)
                .is_some_and(|setup| setup.is_none());
        if !on_host && !skipped_here {
            if let (Some(turns), false) = (job.turns.as_deref(), admitted) {
                match wait_for_memory(job, turns, &mut log, index, 0, &mut memory_waited) {
                    Ok(waited) => paused += waited,
                    Err((waited, why)) => {
                        paused += waited;
                        let _ = writeln!(
                            log,
                            "\n$ {}\n# in {}\n\n# not run: {why}",
                            step.command, step.dir
                        );
                        results.push(CheckStepResult {
                            index: index as u32,
                            status: CheckState::Fail,
                            duration_ms: 0,
                            detail: Some(why.clone()),
                            host: None,
                            peak_commit: None,
                        });
                        memory_hit = Some(why);
                        status = CheckState::Fail;
                        failing = Some(step.command.clone());
                        break 'steps;
                    }
                }
            }
            admitted = false;
        }
        ran += 1;
        // Why the machine's memory failed this command, when it did.
        let mut env_failure: Option<String> = None;
        // This command was run again for memory already.
        let mut step_retried = false;
        // Its host could not be reached: why, and it runs here instead.
        let mut fall_back: Option<String> = None;
        // Run again when it ran out of memory through the machine's fault.
        let (state, mut detail, mut peak, host, step_started) = loop {
            // The limit counts awake run time: no slot or host waits, and not
            // the PC asleep.
            let deadline = job.awake.deadline(
                job.timeout
                    .saturating_sub(started.awake().saturating_sub(paused.awake)),
            );
            job.progress.step.store(index, Ordering::SeqCst);
            job.progress.step_started.store(now_ms(), Ordering::SeqCst);
            let step_started = Instant::now();
            let mut host = None;
            let mut peak = None;
            let (state, detail) = match &remote {
                #[cfg(sambl_check_host)]
                Remote::Ready {
                    job: remote_job,
                    synced,
                    memory_mb,
                    ..
                } if on_host => {
                    let target = &remote_job.target;
                    host = Some(target.destination.clone());
                    let dir = remote_job.rel_dir(&step.dir).unwrap_or_else(|| ".".into());
                    let _ = writeln!(
                        log,
                        "\n$ {}\n# on {} in {}\n",
                        step.command, target.destination, dir
                    );
                    let repo = synced.iter().find(|repo| repo.rel == step.repo);
                    // A setup step: skipped while the lockfiles and the
                    // command are what the last passing setup there had.
                    let setup_state =
                        repo.filter(|_| step.kind == CheckStepKind::Setup)
                            .map(|repo| {
                                let lockfiles =
                                    repo.lockfile_key.clone().unwrap_or_else(|| "none".into());
                                let unchanged = repo.setup_state.as_deref().and_then(|state| {
                                    let mut parts = state.splitn(3, '\t');
                                    let (lock, check, command) =
                                        (parts.next()?, parts.next()?, parts.next()?);
                                    (lock == lockfiles && command == step.command)
                                        .then(|| check.to_string())
                                });
                                let value = format!("{lockfiles}\t{}\t{}", job.id, step.command);
                                (repo.slug.clone(), value, unchanged)
                            });
                    match setup_state {
                        Some((_, _, Some(since))) => (
                            CheckState::Pass,
                            Some(format!("dependencies unchanged since {since}")),
                        ),
                        setup_state => {
                            let end = check_host::run_step(
                                &check_host::RemoteStep {
                                    job: remote_job,
                                    check_id: &job.id,
                                    index,
                                    dir,
                                    command: &step.command,
                                    memory_mb: *memory_mb,
                                    setup_state: setup_state.map(|(slug, value, _)| (slug, value)),
                                    out_dir: job.out_dir.join(index.to_string()),
                                    bases: check_base::step_vars(
                                        &remote_bases,
                                        &step.repo,
                                        Path::new(&step.dir),
                                    ),
                                    level: job.level,
                                    released: check_base::released_vars(
                                        &job.released,
                                        &step.repo,
                                        Path::new(&step.dir),
                                    ),
                                    stage_bases: job.stage_vars(step),
                                    limits: job.step_limits(step),
                                    waits: Some(&job.board.waits),
                                    awake: &job.awake,
                                },
                                &log,
                                &deadline,
                                &job.stop,
                                &|| format!("timed out after {}", setup::human(job.timeout)),
                            );
                            if end.lost {
                                let why = end.detail.as_deref().unwrap_or("the connection broke");
                                remote_job.states.mark_down(&target.host_id, why);
                            }
                            // Unreachable for the whole reconnect window: the
                            // rest runs here when the host allows it, else the
                            // check fails with why.
                            let mut end = end;
                            if end.unreachable {
                                let why = end.detail.clone().unwrap_or_default();
                                if !remote_job.wait && remote_job.place != CheckWhere::Remote {
                                    fall_back = Some(why);
                                } else {
                                    end.detail = Some(format!(
                                        "{why}; {}",
                                        if remote_job.place == CheckWhere::Remote {
                                            "--where remote: nothing runs on this PC instead"
                                        } else {
                                            "the host's fallback is wait: its commands do not run on this PC instead"
                                        }
                                    ));
                                }
                            }
                            if end.memory_hit.is_some() {
                                memory_hit = end.memory_hit;
                            }
                            (end.status, end.detail)
                        }
                    }
                }
                _ => {
                    // A remote setup step that runs here after a fallback: the
                    // workspace's own setup command, or nothing.
                    let local_setup = if step.remote && step.kind == CheckStepKind::Setup {
                        remote.local_setup(&step.repo)
                    } else {
                        None
                    };
                    match local_setup {
                        Some(None) => {
                            let _ = writeln!(log, "\n$ {}\n# in {}\n", step.command, step.dir);
                            (
                                CheckState::Pass,
                                Some(
                                    "not run here: only the check host's checkout needs it".into(),
                                ),
                            )
                        }
                        Some(Some(command)) => {
                            let _ = writeln!(log, "\n$ {command}\n# in {}\n", step.dir);
                            let here = CheckCommand {
                                command,
                                ..step.clone()
                            };
                            run_step(job, index, &here, &log, &deadline, &local_bases, &mut peak)
                        }
                        None => {
                            let _ = writeln!(log, "\n$ {}\n# in {}\n", step.command, step.dir);
                            run_step(job, index, step, &log, &deadline, &local_bases, &mut peak)
                        }
                    }
                }
            };
            // Refused memory near the commit floor: not the code's fault, so it
            // waits until memory is free for long enough and runs again (once
            // per command, at most `MAX_OOM_RETRIES` per check); refused
            // again, it fails for the environment.
            if state == CheckState::Fail && host.is_none() {
                if let Some(turns) = job.turns.as_deref() {
                    match machine_ran_out(job, turns, oom_retries, step_retried) {
                        crate::memory::OomAnswer::Code => {}
                        crate::memory::OomAnswer::Environment(why) => env_failure = Some(why),
                        crate::memory::OomAnswer::Retry { at_least } => {
                            oom_retries += 1;
                            step_retried = true;
                            let _ = writeln!(
                                log,
                                "\n# {} ({}): a process was refused memory while the machine was near its commit floor, so this check waits until the free commit covers the heavy floor plus {} for this command, long enough to hold, and runs it again (retry {oom_retries} of {})",
                                detail.as_deref().unwrap_or("failed"),
                                setup::human(step_started.elapsed()),
                                crate::memory::size(at_least),
                                crate::memory::MAX_OOM_RETRIES
                            );
                            match wait_for_memory(
                                job,
                                turns,
                                &mut log,
                                index,
                                at_least,
                                &mut memory_waited,
                            ) {
                                Ok(waited) => {
                                    paused += waited;
                                    if !job.stop.load(Ordering::SeqCst) {
                                        let _ = writeln!(log, "# running it again");
                                        continue;
                                    }
                                }
                                Err((waited, why)) => {
                                    paused += waited;
                                    env_failure = Some(why);
                                }
                            }
                        }
                    }
                }
            }
            break (state, detail, peak, host, step_started);
        };
        if let Some(why) = fall_back {
            #[cfg(sambl_check_host)]
            if let Remote::Ready {
                job: remote_job, ..
            } = std::mem::replace(&mut remote, Remote::None)
            {
                let _ = writeln!(
                    log,
                    "\n# {why}; the commands placed there run here from this one on"
                );
                let record = CheckRemote {
                    host: remote_job.target.destination.clone(),
                    fallback: Some(format!("{why}: ran here from this command on")),
                };
                placed = Some(record.clone());
                job.board
                    .placed
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((job.id.clone(), record, false));
                remote = Remote::Here(remote_job);
                ran -= 1;
                redo.set(Some(index));
                continue 'steps;
            }
        }
        // The machine's memory, not the code: say so with the numbers. The
        // peak of a command refused memory is no estimate for its next run.
        if let Some(why) = env_failure {
            detail = Some(format!("{}; {why}", detail.as_deref().unwrap_or("failed")));
            peak = None;
            memory_hit = Some(why);
        }
        let _ = writeln!(
            log,
            "\n# {} ({})",
            detail.as_deref().unwrap_or("exited with code 0"),
            setup::human(step_started.elapsed())
        );
        results.push(CheckStepResult {
            index: index as u32,
            status: state,
            duration_ms: step_started.elapsed().as_millis() as u64,
            detail,
            host,
            peak_commit: peak,
        });
        if state != CheckState::Pass {
            status = state;
            failing = Some(step.command.clone());
            break;
        }
    }
    // Frees the remote checkout for the next check of it.
    drop(remote);
    let ran_for = started.elapsed().saturating_sub(paused.wall);
    // A checkout that moved while its commands ran: what passed is not
    // evidence for its trees.
    let ran_any = results.iter().any(|result| {
        result.status == CheckState::Pass
            && job
                .steps
                .get(result.index as usize)
                .is_some_and(|step| step.unchanged_since.is_none())
    });
    let not_reusable = (ran_any && !job.recheck.is_empty())
        .then(|| {
            let after = work_trees(&job.recheck, &format!("{}-end", job.id), &job.tree_scratch);
            verify_reuse::moved(&job.trees, &after)
        })
        .flatten();
    if let Some(note) = &not_reusable {
        let _ = writeln!(log, "\n# {note}");
    }
    let checkout = before.and_then(|(guard, before)| checkout_guard::settle(&before, guard));
    if let Some(note) = &checkout {
        let _ = writeln!(log, "\n# checkout: {note}");
    }
    let slot_wait = paused.wall.saturating_sub(host_waited.wall);
    let _ = writeln!(
        log,
        "\n# check {}: {} after {}{}{}",
        job.id,
        status.as_str(),
        setup::human(ran_for),
        if slot_wait.is_zero() {
            String::new()
        } else {
            format!(
                ", plus {} waiting for a slot again",
                setup::human(slot_wait)
            )
        },
        if host_waited.wall.is_zero() {
            String::new()
        } else {
            format!(
                ", plus {} waiting for the check host",
                setup::human(host_waited.wall)
            )
        }
    );
    drop(log);
    if job.out_dir.exists() {
        if let Err(error) = std::fs::remove_dir_all(&job.out_dir) {
            tracing::warn!(check = %job.id, path = %job.out_dir.display(), %error, "could not remove a check's output folder");
        }
    }
    for (repo, path) in &job.cleanup {
        if let Err(error) = worktrees::prune_checkout(Some(repo), path) {
            tracing::warn!(check = %job.id, path = %path.display(), %error, "could not remove a check checkout");
        }
    }
    if let Some(root) = job.cleanup.first().and_then(|(_, path)| path.parent()) {
        // The per-check folder of a multi-repo checkout, once empty.
        if root.file_name().is_some_and(|name| name == job.id.as_str()) {
            let _ = std::fs::remove_dir(root);
        }
    }
    // A memory-limit hit is read by the watch thread: let it catch up with
    // what the commands' jobs posted before the daemon reports the failure.
    if status != CheckState::Pass {
        if let Some(memory) = job.memory.as_ref().or(job.budget.as_ref()) {
            if !memory.settle(Duration::from_secs(5)) {
                tracing::warn!(check = %job.id, "the memory watch lags: a cap hit may go unreported");
            }
        }
    }
    Outcome {
        status,
        failing,
        results,
        duration: ran_for,
        checkout,
        remote: placed,
        memory_hit,
        not_reusable,
    }
}

/// Whether the command that just failed here ran out of memory through
/// the machine's fault (the check retried `retries` times already, this
/// command once if `step_retried`): once the memory watch has read what
/// the command's jobs posted, `pump_heavy_jobs` decides
/// (`Daemon::answer_oom_asks`). The code's failure without a memory job,
/// when stopped, or without an answer within half a minute.
fn machine_ran_out(
    job: &CheckJob,
    turns: &Turns,
    retries: u32,
    step_retried: bool,
) -> crate::memory::OomAnswer {
    use crate::memory::OomAnswer;
    let Some(memory) = job.memory.as_ref() else {
        return OomAnswer::Code;
    };
    if !memory.settle(Duration::from_secs(5)) {
        tracing::warn!(check = %job.id, "the memory watch lags: a cap hit may go unnoticed");
    }
    turns
        .oom_answers
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&job.id);
    turns
        .oom_asks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((job.id.clone(), retries, step_retried));
    let deadline = job.awake.deadline(Duration::from_secs(30));
    loop {
        if let Some(answer) = turns
            .oom_answers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&job.id)
        {
            return answer;
        }
        if job.stop.load(Ordering::SeqCst) || deadline.passed() {
            return OomAnswer::Code;
        }
        std::thread::sleep(POLL);
    }
}

/// How often a check waiting for memory before a command asks again.
const MEMORY_ASK_EVERY: Duration = Duration::from_secs(1);

/// Before command `index` runs here (after a memory kill: needing at
/// least `at_least`), wait until the daemon says it fits
/// (`Daemon::answer_memory_asks`: the free commit covered the heavy floor
/// plus its estimate for the settle time), keeping the slot, and log why
/// it waits once. How long it waited; `Err` with the environment reason
/// once the check's memory waits (`waited`, awake time) reach its time
/// limit. Stopped, it returns at once (the command then sees the stop).
fn wait_for_memory(
    job: &CheckJob,
    turns: &Turns,
    log: &mut std::fs::File,
    index: usize,
    at_least: u64,
    waited: &mut Duration,
) -> Result<Spent, (Spent, String)> {
    let since = awake::stopwatch(&job.awake);
    let mut last: Option<String> = None;
    loop {
        if job.stop.load(Ordering::SeqCst) {
            let spent = since.spent();
            *waited += spent.awake;
            return Ok(spent);
        }
        match ask_memory(job, turns, index, at_least) {
            // It fit at its first ask: the round trip is no wait (nor a
            // pause the check's last line names).
            Some(None) if last.is_none() => return Ok(Spent::default()),
            Some(None) => {
                let spent = since.spent();
                *waited += spent.awake;
                let _ = writeln!(
                    log,
                    "# memory free for long enough after {}: starting",
                    setup::human(spent.wall)
                );
                return Ok(spent);
            }
            Some(Some(reason)) => {
                if last.is_none() {
                    let _ = writeln!(log, "\n# {reason}");
                }
                last = Some(reason);
            }
            // The daemon did not answer: ask again.
            None => {}
        }
        let spent = since.spent();
        if waited.saturating_add(spent.awake) >= job.timeout {
            *waited += spent.awake;
            let why = format!(
                "not enough memory on this PC (the machine's, not the code's): waited {} for memory before this command, as long as the check's time limit{}",
                setup::human(spent.wall),
                last.as_deref()
                    .map(|reason| format!("; last {reason}"))
                    .unwrap_or_default()
            );
            let _ = writeln!(log, "# {why}");
            return Err((spent, why));
        }
        std::thread::sleep(MEMORY_ASK_EVERY);
    }
}

/// Ask the daemon whether command `index` may start here now: `None`
/// without an answer within half a minute (or when stopped), else its
/// answer (`None`: it fits; else why it waits).
fn ask_memory(
    job: &CheckJob,
    turns: &Turns,
    index: usize,
    at_least: u64,
) -> Option<Option<String>> {
    turns
        .memory_answers
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&job.id);
    turns
        .memory_asks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((job.id.clone(), index, at_least));
    let deadline = job.awake.deadline(Duration::from_secs(30));
    loop {
        if let Some(answer) = turns
            .memory_answers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&job.id)
        {
            return Some(answer);
        }
        if job.stop.load(Ordering::SeqCst) || deadline.passed() {
            return None;
        }
        std::thread::sleep(POLL);
    }
}

/// The work trees of `dirs` (rel, where a check reads it) as Git would
/// commit them (`work_tree::work_tree`), each `None` when Git cannot
/// say. Runs Git: never under the daemon lock while serving.
pub(crate) fn work_trees(
    dirs: &[(String, PathBuf)],
    tag: &str,
    scratch: &Path,
) -> Vec<verify_reuse::RepoNow> {
    dirs.iter()
        .map(|(repo, dir)| verify_reuse::RepoNow {
            repo: repo.clone(),
            tree: crate::work_tree::work_tree(dir, tag, scratch)
                .map(|found| found.tree)
                .map_err(|error| {
                    tracing::info!(repo = %repo, dir = %dir.display(), %error, "no work tree for check reuse");
                })
                .ok(),
            merged: None,
            entries: None,
        })
        .collect()
}

/// A stage check's work trees, hashed before the daemon lock is taken
/// (`Daemon::check_trees_job`, `http`).
pub(crate) struct CheckTrees {
    attempt_id: String,
    dirs: Vec<(String, PathBuf)>,
    scratch: PathBuf,
    /// List every path of each tree too: a test command of the workspace
    /// declares inputs (`check_inputs`).
    list: bool,
    repos: Vec<verify_reuse::RepoNow>,
}

impl CheckTrees {
    /// Hash them (and list them): Git, outside the lock.
    pub(crate) fn run(mut self) -> Self {
        self.repos = work_trees(
            &self.dirs,
            &format!("start-{}", self.attempt_id),
            &self.scratch,
        );
        if self.list {
            check_inputs::list_repos(&mut self.repos, &self.dirs);
        }
        self
    }
}

/// Whether a test command of `entries` declares inputs.
fn declares_inputs(entries: &[KnowledgeEntry]) -> bool {
    entries.iter().any(|entry| {
        entry.test_commands.as_ref().is_some_and(|commands| {
            commands.lists().iter().any(|(_, list)| {
                list.iter().any(|command| {
                    split_command_annotation(command)
                        .is_ok_and(|(_, declared, _)| !declared.is_empty())
                })
            })
        })
    })
}

/// The next command runs in pool `to` (on the check host or here): give
/// the slot up and wait until `pump_heavy_jobs` hands over one of `to`,
/// ahead of checks that have not started (or until the check is stopped).
/// How long it waited.
fn give_turn(
    job: &CheckJob,
    turns: &Turns,
    log: &mut std::fs::File,
    done: usize,
    total: usize,
    to: &Pool,
) -> Spent {
    let since = awake::stopwatch(&job.awake);
    job.gate.set(false);
    turns
        .yielded
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((job.id.clone(), to.clone()));
    let (slot, place) = match to {
        Pool::Local => ("heavy-job slot", "here"),
        Pool::Host(_) => ("remote slot", "on the check host"),
        Pool::Light => (
            "turn for memory",
            "here (light commands, no heavy-job slot)",
        ),
    };
    let _ = if done == 0 {
        writeln!(
            log,
            "\n# the first command runs {place}: queueing for a {slot}"
        )
    } else {
        writeln!(
            log,
            "\n# {done}/{total} commands done; the next one runs {place}: queueing for a {slot}, ahead of checks that have not started"
        )
    };
    job.gate.wait(&job.stop);
    let waited = since.spent();
    if !job.stop.load(Ordering::SeqCst) {
        let _ = writeln!(
            log,
            "# {slot} free after {}: carrying on",
            setup::human(waited.wall)
        );
    }
    waited
}

/// Run one step until it exits, times out or is stopped.
fn run_step(
    job: &CheckJob,
    index: usize,
    step: &CheckCommand,
    log: &std::fs::File,
    deadline: &Deadline,
    bases: &[Base],
    peak: &mut Option<u64>,
) -> (CheckState, Option<String>) {
    if job.stop.load(Ordering::SeqCst) {
        return (CheckState::Cancelled, Some("cancelled".into()));
    }
    let timed_out = || format!("timed out after {}", setup::human(job.timeout));
    if deadline.passed() {
        return (CheckState::Timeout, Some(timed_out()));
    }
    // The output comes through pipes the step copies into the log, so the
    // no-output watchdog sees it (`step_watch`).
    let (out_log, err_log) = match (log.try_clone(), log.try_clone()) {
        (Ok(out_log), Ok(err_log)) => (out_log, err_log),
        (Err(error), _) | (_, Err(error)) => {
            return (CheckState::Fail, Some(format!("log: {error}")));
        }
    };
    let out = job.out_dir.join(index.to_string());
    if let Err(error) = std::fs::create_dir_all(&out) {
        return (
            CheckState::Fail,
            Some(format!("create {}: {error}", out.display())),
        );
    }
    let mut command = setup::shell(&step.command);
    for name in check_base::inherited() {
        command.env_remove(name);
    }
    for var in check_base::step_vars(bases, &step.repo, Path::new(&step.dir)) {
        command.env(var.name, var.commit);
    }
    for var in check_base::released_vars(&job.released, &step.repo, Path::new(&step.dir)) {
        command.env(var.name, var.commit);
    }
    for var in job.stage_vars(step) {
        command.env(var.name, var.commit);
    }
    // A sccache server of its own, in this command's job (`warm_build`).
    let port = matches!(job.warm, Warm::On(_))
        .then(warm_build::free_port)
        .flatten();
    for (name, value) in job.warm.vars(port) {
        command.env(name, value);
    }
    let mut child = match command
        .current_dir(&step.dir)
        .env("SAMBL_CHECK_ID", &job.id)
        .env(check_base::LEVEL_VAR, job.level.as_str())
        .env("VERIFY_OUT", &out)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return (CheckState::Fail, Some(format!("could not start: {error}"))),
    };
    // The daemon-wide budget, the check's memory cap (nested inside it),
    // then the kill-on-close job nested inside that: everything the command
    // starts is capped and dies with it.
    if let Some(budget) = &job.budget {
        if let Err(error) = budget.adopt(child.id()) {
            tracing::warn!(check = %job.id, %error, "check command runs outside the memory budget");
        }
    }
    if let Some(memory) = &job.memory {
        if let Err(error) = memory.adopt(child.id()) {
            tracing::warn!(check = %job.id, %error, "check command runs without a memory limit");
        }
    }
    let tree = sambl_natives::job::ReapJob::new().ok();
    if let Some(tree) = &tree {
        let _ = tree.adopt(child.id());
    }
    let limits = crate::step_watch::Running::start(&job.step_limits(step), &job.awake, deadline);
    let watch = Arc::new(crate::step_watch::Watch::new(&job.awake));
    let copiers = [
        child
            .stdout
            .take()
            .map(|out| copy_output(out, out_log, &watch)),
        child
            .stderr
            .take()
            .map(|err| copy_output(err, err_log, &watch)),
    ];
    // The command's last lines when one of its own limits stopped it,
    // taken before the kill (whatever the kill makes it print is not why
    // it stopped). The check's deadline keeps its detail as it was.
    let mut stopped_at = None;
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if job.stop.load(Ordering::SeqCst) => {
                break Err((CheckState::Cancelled, "cancelled".to_string()))
            }
            Ok(None) => match limits.passed(&watch, &step.command, &timed_out) {
                Some(detail) => {
                    if detail != timed_out() {
                        stopped_at = Some(watch.last_lines());
                    }
                    break Err((CheckState::Timeout, detail));
                }
                None => std::thread::sleep(POLL),
            },
            Err(error) => break Err((CheckState::Fail, format!("wait: {error}"))),
        }
    };
    // Its tree's peak commit, for the command's next estimate.
    *peak = tree.as_ref().and_then(|tree| tree.peak_commit());
    // Whatever the command left running dies with it, which also closes
    // the pipes those processes hold.
    if let Some(tree) = &tree {
        let _ = tree.terminate();
    }
    if ended.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let threads: Vec<_> = copiers.into_iter().flatten().collect();
    if pipes_closed(|| threads.iter().all(|thread| thread.is_finished())) {
        for thread in threads {
            let _ = thread.join();
        }
    } else {
        tracing::warn!(check = %job.id, "a process outside the check command's tree holds its output open");
        let _ = writeln!(
            &mut &*log,
            "# the command ended, but a process it started kept its output open"
        );
    }
    match ended {
        Ok(status) if status.success() => (CheckState::Pass, None),
        Ok(status) => (
            CheckState::Fail,
            Some(match status.code() {
                Some(code) => format!("exited with code {code}"),
                None => "was killed".into(),
            }),
        ),
        Err((state, detail)) => match stopped_at {
            Some(lines) => {
                let _ = (&*log).write_all(crate::step_watch::stopped_tail(&lines).as_bytes());
                (
                    state,
                    Some(crate::step_watch::with_last_line(detail, &lines)),
                )
            }
            None => (state, Some(detail)),
        },
    }
}

/// Copy a local command's output into the check log as it comes,
/// stamping `watch` with it.
fn copy_output(
    mut from: impl std::io::Read + Send + 'static,
    mut log: std::fs::File,
    watch: &Arc<crate::step_watch::Watch>,
) -> std::thread::JoinHandle<()> {
    let watch = Arc::clone(watch);
    std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    watch.output(&buffer[..n]);
                    let _ = log.write_all(&buffer[..n]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    })
}

/// Wait for a local command's output copiers (`done`) once its tree is
/// gone. False when something outside the tree still holds the pipes
/// after a while: the copiers are then left to finish whenever they can.
fn pipes_closed(done: impl Fn() -> bool) -> bool {
    let deadline = AwakeClock::system().deadline(Duration::from_secs(10));
    while !done() {
        if deadline.passed() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// A command that uses a placeholder only a worker can fill in.
fn placeholder_in(command: &str) -> Option<&'static str> {
    TEST_COMMAND_PLACEHOLDERS
        .iter()
        .map(|(name, _)| *name)
        .find(|name| command.contains(name))
}

/// `3 min 5 s` from milliseconds.
/// "verified at <sha>, N commits since".
pub(crate) fn verified_since_text(verified: &str, since: u32) -> String {
    let short: String = verified.chars().take(10).collect();
    let commits = if since == 1 { "commit" } else { "commits" };
    format!("verified at {short}, {since} {commits} since")
}

fn human_ms(ms: u64) -> String {
    setup::human(Duration::from_millis(ms))
}

/// Epoch ms in a record ("" or garbage = 0).
fn ms(text: &str) -> u64 {
    text.parse().unwrap_or(0)
}

/// The check log's lines on which commands run and which an earlier pass
/// stands for, per repo tree (`verify_reuse::decide`).
fn reuse_preamble(trees: &[CheckedTree], steps: &[CheckCommand]) -> String {
    if trees.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n# which commands run (an earlier pass at the same trees stands for the others):\n",
    );
    for tree in trees {
        let name = if tree.repo.is_empty() {
            "the checkout"
        } else {
            &tree.repo
        };
        out.push_str(&format!("#   {name}: {}\n", tree.reason));
    }
    let kept = steps
        .iter()
        .filter(|step| step.kind == CheckStepKind::Test && step.unchanged_since.is_some())
        .count();
    let tests = steps
        .iter()
        .filter(|step| step.kind == CheckStepKind::Test)
        .count();
    if kept > 0 {
        out.push_str(&format!(
            "#   {kept} of {tests} commands are not run{}\n",
            if kept == tests {
                ": the check takes no slot"
            } else {
                ""
            }
        ));
    }
    out.push_str(&inputs_unread(steps));
    out
}

/// The log lines on commands whose declared inputs could not be read (an
/// area not in `check_inputs::AREAS_FILE`, a tree Git could not list): they
/// key on whole trees.
fn inputs_unread(steps: &[CheckCommand]) -> String {
    steps
        .iter()
        .filter(|step| {
            step.kind == CheckStepKind::Test
                && !step.inputs.is_empty()
                && !check_inputs::by_inputs(step)
        })
        .map(|step| {
            let paths: Vec<&str> = step
                .inputs
                .iter()
                .map(|input| input.path.as_str())
                .collect();
            format!(
                "#   `{}`: its inputs ({}) could not all be read, so it keys on whole trees\n",
                step.command,
                paths.join(", ")
            )
        })
        .collect()
}

/// What a step names as the test-commands entry it comes from
/// (`CheckCommand::knowledge`): "kn-79372 v10".
fn knowledge_version(entry: &KnowledgeEntry) -> String {
    format!("{} v{}", entry.id.0, entry.version)
}

/// The test-commands entry among `entries` that lists `command` (bare, at
/// any level or list), in its version, with the inputs and the light mark
/// the listing declares: for a command given with `--commands`.
fn knowledge_listing(
    entries: &[KnowledgeEntry],
    command: &str,
) -> Option<(String, CommandAnnotation)> {
    entries.iter().find_map(|entry| {
        let commands = entry.test_commands.as_ref()?;
        commands.lists().iter().find_map(|(_, list)| {
            list.iter().find_map(|listed| {
                let (marks, bare) = parse_command_annotation(listed).ok()?;
                (bare.trim() == command).then(|| (knowledge_version(entry), marks))
            })
        })
    })
}

/// Longest `text` that ends on a whole UTF-8 character.
fn whole_chars(bytes: &[u8]) -> usize {
    let len = bytes.len();
    for back in 1..=len.min(4) {
        let byte = bytes[len - back];
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let width = match byte {
            0x00..=0x7F => 1,
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return len,
        };
        return if back < width { len - back } else { len };
    }
    len
}

/// One line on how a check ended: `check-7 fail after 3 min: \`cargo test\`
/// (exited with code 101)`.
pub(crate) fn summary_line(check: &Check) -> String {
    let after = check
        .duration_ms
        .map(|ms| format!(" after {}", human_ms(ms)))
        .unwrap_or_default();
    let mut line = format!("{} {}{after}", check.id, check.status.as_str());
    if let Some(remote) = &check.remote {
        match &remote.fallback {
            // A refused `--where remote` check ran nothing here.
            Some(fallback) if fallback.starts_with(WHERE_REMOTE_REFUSED) => {}
            Some(_) => line.push_str(" on this PC"),
            None if check.results.iter().any(|result| result.host.is_some()) => {
                line.push_str(&format!(" on {}", remote.host))
            }
            None => {}
        }
    }
    if let Some(command) = &check.failing_command {
        let detail = check
            .results
            .iter()
            .rev()
            .find(|result| result.status != CheckState::Pass)
            .and_then(|result| result.detail.clone());
        line.push_str(&format!(": `{command}`"));
        if let Some(detail) = detail {
            line.push_str(&format!(" ({detail})"));
        }
    }
    line
}

/// What a check did, for a brief or a message: every step with how it
/// ended, the memory hit, the last lines and the log.
pub(crate) fn report(check: &Check) -> String {
    let mut out = vec![summary_line(check)];
    for (index, step) in check.commands.iter().enumerate() {
        let result = check
            .results
            .iter()
            .find(|result| result.index as usize == index);
        let state = match result {
            Some(result) => format!(
                "{} in {}{}{}",
                result.status.as_str(),
                human_ms(result.duration_ms),
                result
                    .host
                    .as_ref()
                    .map(|host| format!(" on {host}"))
                    .unwrap_or_default(),
                result
                    .detail
                    .as_ref()
                    .map(|detail| format!(", {detail}"))
                    .unwrap_or_default()
            ),
            None => "not run".into(),
        };
        let place = if step.repo.is_empty() {
            String::new()
        } else {
            format!(" (in {})", step.repo)
        };
        let kind = match step.kind {
            CheckStepKind::Test => "",
            CheckStepKind::Setup => "setup: ",
            CheckStepKind::Merge => "merge: ",
        };
        out.push(format!("- {kind}`{}`{place}: {state}", step.command));
    }
    for skipped in &check.skipped {
        out.push(format!("- not run: {skipped}"));
    }
    let trees = check.tree_lines();
    if !trees.is_empty() {
        out.push(format!(
            "Repos (incremental final verification):\n{}",
            trees
                .iter()
                .map(|line| format!("  {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    if let Some(remote) = &check.remote {
        out.push(match &remote.fallback {
            Some(fallback) => format!("Check host {}: {fallback}", remote.host),
            None => format!("Check host: {}", remote.host),
        });
    }
    if let Some(hit) = &check.memory_limit_hit {
        out.push(format!("Memory: {hit}"));
    }
    if let Some(changes) = &check.checkout_changes {
        out.push(format!("Checkout: {changes}"));
    }
    if let Some(lines) = check
        .last_lines
        .as_deref()
        .filter(|lines| !lines.is_empty())
    {
        out.push(format!("Last lines of the log:\n{lines}"));
    }
    out.push(format!("Full log: {}", check.log_path));
    out.join("\n")
}

/// What a new check is.
pub(crate) struct NewCheck {
    pub id: String,
    pub run_id: RunId,
    pub purpose: CheckPurpose,
    pub stage_id: Option<StageId>,
    pub attempt_id: Option<String>,
    pub agent: Option<String>,
    pub level: Option<TestLevel>,
    pub mode: Option<FinalVerificationMode>,
    pub commands: Vec<CheckCommand>,
    pub skipped: Vec<String>,
    pub commit: Option<String>,
    /// Each repo's commit, in a multi-repo checkout.
    pub repo_commits: Vec<CheckedCommit>,
    /// A Verify plan check's repo trees (`verify_reuse`).
    pub trees: Vec<CheckedTree>,
    /// The user asked for this Verify plan check to run in full.
    pub full_requested: bool,
    pub timeout: Duration,
    pub started_by: String,
    /// Results of steps the daemon already did (the merge).
    pub done: Vec<CheckStepResult>,
    /// Lines written to the log before the first command.
    pub preamble: String,
    /// The merge failed: the check ends at once with this as its last lines.
    pub failed: Option<String>,
    pub cleanup: Vec<(PathBuf, PathBuf)>,
    /// Where the commands run when the workspace has a check host.
    pub place: CheckWhere,
    /// The checkout the commands run in, and its repos (rel, path; empty
    /// for a single repo): what a check host syncs.
    pub root: PathBuf,
    pub repos: Vec<(String, PathBuf)>,
    /// What each repo's commit is compared with for `SAMBL_BASE_<REPO>`
    /// (`check_base`).
    pub bases: Vec<BaseRef>,
    /// `CheckJob::evidence`.
    pub evidence: HashMap<String, String>,
    /// `CheckJob::recheck`.
    pub recheck: Vec<(String, PathBuf)>,
}

/// Where a check's steps run (`Daemon::place_check`).
struct Placement {
    remote: Option<check_host::RemoteJob>,
    record: Option<CheckRemote>,
    /// The pool of its first step.
    pool: Pool,
    /// The check host is known down and the check may run here: its
    /// remote commands will run on this PC (so they are not light).
    falls_back: bool,
    /// `--where remote`: the step that cannot run on the check host, and
    /// why. The check fails before running anything.
    refused: Option<(usize, String)>,
}

/// The first step of `new` that would run: not a merge, no earlier pass
/// standing for it.
/// `--where remote` without a host: refused before anything runs.
fn no_host(new: &NewCheck, here: Placement, place: CheckWhere, why: &str) -> Placement {
    Placement {
        refused: first_to_run(new)
            .filter(|_| place == CheckWhere::Remote)
            .map(|index| refusal(new, index, why)),
        ..here
    }
}

fn first_to_run(new: &NewCheck) -> Option<usize> {
    new.commands
        .iter()
        .position(|step| step.kind != CheckStepKind::Merge && step.unchanged_since.is_none())
}

/// `--where remote`'s refusal of `new`'s step `index`: why it cannot run on
/// the check host (`Placement::refused`).
fn refusal(new: &NewCheck, index: usize, why: &str) -> (usize, String) {
    (
        index,
        format!(
            "{WHERE_REMOTE_REFUSED}`{}` cannot run on the check host: {why}; nothing ran",
            new.commands[index].command
        ),
    )
}

/// The directory of `repo`'s commands: `root` for "", else its checkout.
fn repo_dir_in(root: &Path, repos: &[(String, PathBuf)], repo: &str) -> Option<PathBuf> {
    if repo.is_empty() {
        return Some(root.to_path_buf());
    }
    repos
        .iter()
        .find(|(rel, _)| rel == repo)
        .map(|(_, path)| path.clone())
}

/// The HEAD a check starts on: of `root` alone, or of each repo checkout
/// (the first is also the check's `commit`).
pub(crate) fn commits_at(
    root: &Path,
    repos: &[(String, PathBuf)],
) -> (Option<String>, Vec<CheckedCommit>) {
    if repos.is_empty() {
        return (worktrees::rev_parse(root, "HEAD").ok(), Vec::new());
    }
    let commits: Vec<CheckedCommit> = repos
        .iter()
        .filter_map(|(repo, path)| {
            let commit = worktrees::rev_parse(path, "HEAD").ok()?;
            Some(CheckedCommit {
                repo: repo.clone(),
                commit,
            })
        })
        .collect();
    (commits.first().map(|first| first.commit.clone()), commits)
}

/// A repo a landing moved: its base branch went from `from` to `tip`.
pub(crate) struct Landed {
    pub(crate) repo: String,
    pub(crate) base: String,
    pub(crate) from: String,
    pub(crate) tip: String,
}

/// What a cloud session of an after-landing check left to this PC or the
/// check host (`cloud_verify`): only `only` runs, under `preamble`.
pub(crate) struct AfterLandingRemainder {
    pub(crate) only: Vec<String>,
    pub(crate) preamble: String,
    pub(crate) started_by: String,
}

/// Commands to run, from test-commands entries: where they run and what was
/// left out.
pub(crate) struct Planned {
    pub commands: Vec<CheckCommand>,
    pub skipped: Vec<String>,
}

/// What Verify plan's merge of the base into the plan branches came to
/// (`Daemon::verification_merges`).
pub(crate) struct VerifyMerges {
    /// The merge steps, one per plan repo tried.
    pub steps: Vec<CheckCommand>,
    pub done: Vec<CheckStepResult>,
    pub preamble: String,
    /// A merge failed: why.
    pub failed: Option<String>,
    /// Each plan repo's tree before the merge, when the merge ran.
    pub merged_from: HashMap<String, Option<String>>,
}

/// A cloud attempt's intake check (`Daemon::start_cloud_intake_check`).
pub(crate) struct IntakeCheck {
    /// `None`: no command runs at `level`, nothing started.
    pub check_id: Option<String>,
    pub level: TestLevel,
    /// Commands left out, and why.
    pub skipped: Vec<String>,
    pub seqs: Vec<u64>,
}

impl Daemon {
    /// Where check logs go: `<data dir>/check-logs`, or a folder under the
    /// temp dir for an in-memory journal. A test daemon keeps them in its
    /// own worktree root (marked per test process), never loose in
    /// `%TEMP%`.
    fn check_log_dir(&self) -> PathBuf {
        match &self.data_dir {
            Some(dir) => dir.join("check-logs"),
            None if cfg!(test) || crate::test_mode::active() => self
                .worktree_root
                .join("sambl-check-logs")
                .join(&self.instance_id),
            None => std::env::temp_dir()
                .join("sambl-check-logs")
                .join(&self.instance_id),
        }
    }

    /// The output folder of check `id` of `run` (`CheckJob::out_dir`):
    /// `<worktree base>/sambl-checks/<journal id>/<check id>-out`, next to
    /// the checkouts of after-landing checks.
    fn check_out_dir(&self, run: Option<&Run>, id: &str) -> PathBuf {
        run.map(|run| self.worktree_base_of(run))
            .unwrap_or_else(|| self.worktree_root.clone())
            .join("sambl-checks")
            .join(&self.instance_id)
            .join(format!("{id}-out"))
    }

    /// Where hashing a check's work trees keeps its temporary index files
    /// (`work_tree::work_tree`).
    fn check_tree_scratch(&self) -> PathBuf {
        self.worktree_root
            .join("sambl-checks")
            .join(&self.instance_id)
            .join("tree-index")
    }

    /// Every repo of `run`'s workspace and where a check in `root` reads
    /// it: a repo checkout of the check's (`repos`), else the repo's place
    /// under the root (a link to the plan worktree or the user's checkout).
    /// A single-repo workspace's one repo, "", is the root itself.
    fn check_tree_dirs(
        run: &Run,
        root: &Path,
        repos: &[(String, PathBuf)],
    ) -> Vec<(String, PathBuf)> {
        let workspace: Vec<String> = run.workspace_repos.clone().unwrap_or_default();
        if workspace.is_empty() && repos.is_empty() {
            return vec![(String::new(), root.to_path_buf())];
        }
        let mut dirs: Vec<(String, PathBuf)> = repos.to_vec();
        // Repos of a multi-repo root not discovered yet: the root itself
        // stands for them, and has no tree, so a command there always runs.
        if workspace.is_empty() {
            dirs.push((String::new(), root.to_path_buf()));
        }
        for rel in workspace {
            if !dirs.iter().any(|(known, _)| *known == rel) {
                let dir = multirepo::join_rel(root, &rel);
                dirs.push((rel, dir));
            }
        }
        dirs.sort();
        dirs
    }

    /// Where an attempt's checks run: its checkout and that checkout's
    /// repos (rel, path; empty for a single repo), else the plan's cwd.
    fn attempt_check_checkout(
        &self,
        run_id: &RunId,
        attempt: &StageAttempt,
    ) -> (PathBuf, Vec<(String, PathBuf)>) {
        match &attempt.worktree {
            Some(checkout) => (
                PathBuf::from(&checkout.path),
                checkout
                    .repos
                    .iter()
                    .map(|repo| (repo.repo.clone(), PathBuf::from(&repo.path)))
                    .collect(),
            ),
            None => (PathBuf::from(self.cwd_for_run(run_id)), Vec::new()),
        }
    }

    /// `CheckStart`: what the work trees of the attempt's checkout are
    /// hashed from, so `http` hashes them before taking the lock. `None`
    /// when the attempt or its plan is unknown (`start_attempt_check` says
    /// why).
    pub(crate) fn check_trees_job(&self, run_id: &RunId, attempt_id: &str) -> Option<CheckTrees> {
        let attempt = self.journal.attempt(attempt_id).ok()??;
        let run = self.run_by_id(run_id)?;
        let (root, repos) = self.attempt_check_checkout(run_id, &attempt);
        let list = self
            .test_command_sets(&run, None)
            .is_ok_and(|entries| declares_inputs(&entries));
        Some(CheckTrees {
            attempt_id: attempt_id.to_string(),
            dirs: Self::check_tree_dirs(&run, &root, &repos),
            scratch: self.check_tree_scratch(),
            list,
            repos: Vec::new(),
        })
    }

    /// The work trees `check_trees_job` hashed, for the `CheckStart` about
    /// to be handled; `None` after it.
    pub(crate) fn set_check_trees(&mut self, trees: Option<CheckTrees>) {
        self.checks.staged_trees = trees;
    }

    /// The pass index, loaded from the journal's recent checks the first
    /// time (`verify_reuse::LOAD_CHECKS_MAX` at most, none older than
    /// `MAX_AGE_MS`); every check that ends since is added as it ends.
    fn load_pass_index(&mut self) -> Result<(), DaemonError> {
        if self.checks.passes.loaded {
            return Ok(());
        }
        let workspaces: HashMap<RunId, String> = self
            .journal
            .runs()?
            .into_iter()
            .map(|run| {
                let workspace = workspace_key(&run.root, &run.id);
                (run.id, workspace)
            })
            .collect();
        let now = Self::now_millis();
        let passes = &mut self.checks.passes;
        let mut seen = 0;
        self.journal.visit_checks_newest_first(|check| {
            seen += 1;
            let started: u64 = check.started_at.parse().unwrap_or(0);
            if seen > verify_reuse::LOAD_CHECKS_MAX
                || now.saturating_sub(started) > verify_reuse::MAX_AGE_MS
            {
                return false;
            }
            if let Some(workspace) = workspaces.get(&check.run_id) {
                passes.add(workspace, &check);
            }
            true
        })?;
        passes.loaded = true;
        Ok(())
    }

    /// The last release of each repo of `workspace` whose releasing check
    /// passed: evidence for its commands while the repo's tree is the
    /// released one (`verify_reuse::ReleaseEvidence`).
    fn release_evidence(
        &self,
        workspace: &str,
    ) -> Result<Vec<verify_reuse::ReleaseEvidence>, DaemonError> {
        let mut out = Vec::new();
        for record in self.last_releases(workspace, None)? {
            let Some(check_id) = &record.check_id else {
                continue;
            };
            if let Some(check) = self.journal.check(check_id)? {
                out.extend(verify_reuse::ReleaseEvidence::of(&record, &check));
            }
        }
        Ok(out)
    }

    /// The last release of each repo of a check (`bases`: its repos and
    /// their checkouts), for `SAMBL_RELEASED_<REPO>`.
    fn check_released(
        &self,
        run: Option<&Run>,
        bases: &[BaseRef],
    ) -> Result<Vec<check_base::Released>, DaemonError> {
        let Some(run) = run else {
            return Ok(Vec::new());
        };
        let records = self.last_releases(&workspace_key(&run.root, &run.id), None)?;
        let now = Self::now_millis();
        Ok(bases
            .iter()
            .filter_map(|base| {
                let record = records.iter().find(|record| record.repo == base.repo)?;
                Some(check_base::Released {
                    repo: base.repo.clone(),
                    dir: base.dir.clone(),
                    commit: record.commit.clone(),
                    note: format!(
                        "{}, {}",
                        record.label(),
                        verify_reuse::ago(record.at.parse().unwrap_or(0), now)
                    ),
                })
            })
            .collect())
    }

    /// A check of a stage attempt: the attempt and, per repo of the check,
    /// the commit the attempt started from (`SAMBL_STAGE_BASE_<REPO>`).
    /// `None` for Verify plan, after-landing and checks without an attempt.
    fn check_stage_bases(
        &self,
        new: &NewCheck,
    ) -> Result<Option<(String, Vec<Base>)>, DaemonError> {
        let Some(attempt_id) = new.attempt_id.as_deref() else {
            return Ok(None);
        };
        if new.purpose != CheckPurpose::Attempt {
            return Ok(None);
        }
        let Some(attempt) = self.journal.attempt(attempt_id)? else {
            return Ok(None);
        };
        if self
            .journal
            .stage(&attempt.run_id, &attempt.stage_id)?
            .is_some_and(|stage| Self::is_auto_verify(&stage))
        {
            return Ok(None);
        }
        Ok(Some((
            attempt.id.clone(),
            check_base::stage_bases(&new.bases, &attempt.start_commits),
        )))
    }

    /// Add the passes of `check`, which just ended, to the index (once it
    /// is loaded; loading reads them from the journal anyway).
    fn record_passes(&mut self, check: &Check) {
        if !self.checks.passes.loaded {
            return;
        }
        if let Some(run) = self.run_by_id(&check.run_id) {
            let workspace = workspace_key(&run.root, &run.id);
            self.checks.passes.add(&workspace, check);
        }
    }

    /// What each repo of a check in `root` (`repos`: rel, checkout; empty
    /// for a single repo) is compared with for `SAMBL_BASE_<REPO>`: the
    /// plan's base branch of that repo (its plan branch's, else the
    /// configured one; with neither, none: its variable stays unset). No
    /// Git here: the check's thread resolves them.
    pub(crate) fn check_bases(
        &self,
        run: &Run,
        root: &Path,
        repos: &[(String, PathBuf)],
    ) -> Vec<BaseRef> {
        let base_of = |rel: &str| {
            run.branches
                .iter()
                .find(|plan| plan.repo == rel)
                .map(|plan| plan.base_branch.clone())
                .or_else(|| self.configured_base(run, rel).ok().flatten())
        };
        let checked: Vec<(String, PathBuf)> = if !repos.is_empty() {
            repos.to_vec()
        } else if run.branches.iter().any(|plan| !plan.repo.is_empty()) {
            // A multi-repo plan checked in its root: each repo below it.
            run.branches
                .iter()
                .map(|plan| (plan.repo.clone(), multirepo::join_rel(root, &plan.repo)))
                .filter(|(_, dir)| dir.is_dir())
                .collect()
        } else {
            vec![(String::new(), root.to_path_buf())]
        };
        checked
            .into_iter()
            .map(|(repo, dir)| BaseRef {
                rev: base_of(&repo)
                    .map(|base| format!("refs/heads/{base}"))
                    .unwrap_or_default(),
                repo,
                dir,
            })
            .collect()
    }

    /// Time limit of a check at `level` (`None` = final verification): the
    /// budget times the over-budget multiple.
    pub(crate) fn check_timeout(testing: &EffectiveTesting, level: Option<TestLevel>) -> Duration {
        let minutes = match level {
            Some(level) => testing.budgets.level(level).value,
            None => testing.budgets.final_verification.value,
        };
        Duration::from_secs(
            u64::from(minutes) * u64::from(testing.over_budget_multiple.value.max(1)) * 60,
        )
    }

    /// The active test-commands entries of `run`'s workspace, each in the
    /// version `run` sees (another plan's unlanded or plan-scoped entry is
    /// left out); with `repos`, only entries for those repos and entries
    /// for every repo.
    pub(crate) fn test_command_sets(
        &self,
        run: &Run,
        repos: Option<&[String]>,
    ) -> Result<Vec<KnowledgeEntry>, DaemonError> {
        let workspace_id = workspace_key(&run.root, &run.id);
        let mut entries = self.journal.knowledge()?;
        entries.retain(|entry| entry.workspace_id == workspace_id);
        // Knowledge follows its code: another plan's unlanded commands are
        // left out (or run as the version they replaced).
        Ok(self
            .knowledge_seen_by(run, &entries)?
            .into_iter()
            .filter(|entry| entry.test_commands.is_some())
            .filter(|entry| match repos {
                Some(repos) if !entry.repos.is_empty() => {
                    entry.repos.iter().any(|repo| repos.contains(repo))
                }
                _ => true,
            })
            .collect())
    }

    /// Place `list` of each entry in its repos' checkouts (the root for an
    /// entry of every repo). Commands with placeholders are left out.
    fn place_commands(
        entries: &[KnowledgeEntry],
        list: impl Fn(&TestCommands) -> Vec<String>,
        root: &Path,
        repos: &[(String, PathBuf)],
    ) -> Planned {
        let mut planned = Planned {
            commands: Vec::new(),
            skipped: Vec::new(),
        };
        for entry in entries {
            let Some(commands) = &entry.test_commands else {
                continue;
            };
            let targets: Vec<String> = if entry.repos.is_empty() {
                vec![String::new()]
            } else {
                entry.repos.clone()
            };
            for command in list(commands) {
                // A command's own limits come off before anything else
                // reads it; entries refuse a bad annotation when written.
                let (own, declared, light, command) = match parse_command_annotation(&command) {
                    Ok((marks, bare)) => {
                        (marks.limits, marks.inputs, marks.light, bare.to_string())
                    }
                    Err(error) => {
                        let note = format!("`{command}` ({error})");
                        if !planned.skipped.contains(&note) {
                            planned.skipped.push(note);
                        }
                        continue;
                    }
                };
                if let Some(name) = placeholder_in(&command) {
                    let note =
                        format!("`{command}` (uses {name}, which only a worker can fill in)");
                    if !planned.skipped.contains(&note) {
                        planned.skipped.push(note);
                    }
                    continue;
                }
                for repo in &targets {
                    let Some(dir) = repo_dir_in(root, repos, repo) else {
                        let note = format!("`{command}` (no checkout of {repo})");
                        if !planned.skipped.contains(&note) {
                            planned.skipped.push(note);
                        }
                        continue;
                    };
                    let step = CheckCommand {
                        repo: repo.clone(),
                        command: command.clone(),
                        dir: dir.to_string_lossy().into_owned(),
                        kind: CheckStepKind::Test,
                        remote: false,
                        unchanged_since: None,
                        knowledge: Some(knowledge_version(entry)),
                        limits: own,
                        inputs: check_inputs::resolve_inputs(
                            &declared,
                            &dir.join(check_inputs::AREAS_FILE),
                        ),
                        light,
                    };
                    // The first entry that lists it names its version.
                    let same = |known: &CheckCommand| {
                        CheckCommand {
                            knowledge: step.knowledge.clone(),
                            ..known.clone()
                        } == step
                    };
                    if !planned.commands.iter().any(same) {
                        planned.commands.push(step);
                    }
                }
            }
        }
        planned
    }

    /// The final verification's commands for `run` in `mode`: every suite
    /// (the full level), plus the e2e scripts for `full-suites-e2e`, plus
    /// the real-agent checks unless the plan never runs them.
    pub(crate) fn final_commands(
        &self,
        run: &Run,
        testing: &EffectiveTesting,
        root: &Path,
        repos: &[(String, PathBuf)],
    ) -> Result<Planned, DaemonError> {
        let mode = testing.final_verification_mode.value;
        let real_agent = testing.real_agent_checks.value != RealAgentChecks::Never;
        let only: Option<Vec<String>> =
            (!repos.is_empty()).then(|| repos.iter().map(|(rel, _)| rel.clone()).collect());
        let entries = self.test_command_sets(run, only.as_deref())?;
        Ok(Self::place_commands(
            &entries,
            |commands| {
                let mut list = commands.runs_at(TestLevel::Full);
                if mode == FinalVerificationMode::FullSuitesE2e {
                    list.extend(commands.e2e.iter().cloned());
                }
                if real_agent {
                    list.extend(commands.real_agent.iter().cloned());
                }
                let mut unique: Vec<String> = Vec::new();
                for command in list {
                    if !unique.contains(&command) {
                        unique.push(command);
                    }
                }
                unique
            },
            root,
            repos,
        ))
    }

    /// The workspace setup commands of the repos `planned` runs in, as
    /// steps before them, for a checkout that may lack dependencies.
    pub(crate) fn setup_steps(
        &self,
        run: &Run,
        root: &Path,
        repos: &[(String, PathBuf)],
    ) -> Vec<CheckCommand> {
        let settings = self.workspace_settings_of(run);
        let mut targets: Vec<(String, PathBuf)> = Vec::new();
        if repos.is_empty() {
            targets.push((String::new(), root.to_path_buf()));
        } else {
            targets.extend(repos.iter().cloned());
        }
        targets
            .into_iter()
            .filter_map(|(repo, dir)| {
                let setup = settings
                    .setup_commands
                    .iter()
                    .find(|setup| setup.repo == repo && !setup.command.trim().is_empty())?;
                Some(CheckCommand {
                    repo,
                    command: setup.command.trim().to_string(),
                    dir: dir.to_string_lossy().into_owned(),
                    kind: CheckStepKind::Setup,
                    remote: false,
                    unchanged_since: None,
                    knowledge: None,
                    limits: CommandLimits::default(),
                    inputs: Vec::new(),
                    light: false,
                })
            })
            .collect()
    }

    /// Journal `new` as started and run it: serving, on a thread of its own;
    /// otherwise inline, applying the outcome at once.
    pub(crate) fn start_check(&mut self, new: NewCheck) -> Result<Vec<u64>, DaemonError> {
        let dir = self.check_log_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|error| DaemonError::Rejected(format!("create {}: {error}", dir.display())))?;
        setup::prune_logs(&dir);
        let log_path = dir.join(format!("{}.log", new.id));
        let run = self.run_by_id(&new.run_id);
        // Checks build and test like workers do: a worker's cap.
        let memory_limit = self.pane_memory_limit(run.as_ref(), true)?;
        let started_at = Self::now_millis();
        // Every command's no-output watchdog and own limit: the plan's
        // testing settings (or the tests' scaled-down ones), each
        // command's own on top.
        let (limits, limits_text) = match self.checks.step_limits {
            Some(limits) => (limits, format!("{} (test override)", limits.describe())),
            None => {
                let testing = match &run {
                    Some(run) => self.effective_testing_of(run)?,
                    None => effective_testing(
                        &self.journal.global_settings()?,
                        None,
                        &PlanSettings::default(),
                    ),
                };
                let (no_output, command) =
                    (testing.no_output_minutes, testing.command_limit_minutes);
                let limits =
                    crate::step_watch::StepLimits::from_minutes(no_output.value, command.value);
                let text = |limit: Option<Duration>, source: TestingSource| match limit {
                    Some(limit) => format!("{} ({})", setup::human(limit), source.as_str()),
                    None => format!("off ({})", source.as_str()),
                };
                let described = format!(
                    "no output {}, command limit {}",
                    text(limits.no_output, no_output.source),
                    text(limits.command, command.source)
                );
                (limits, described)
            }
        };
        let mut new = new;
        let placement = if new.failed.is_none() {
            self.place_check(run.as_ref(), new.purpose, new.place, &mut new)
        } else {
            Placement {
                remote: None,
                record: None,
                pool: Pool::Local,
                falls_back: false,
                refused: None,
            }
        };
        // --where remote refused a command: the check fails at once.
        let mut refused_command = None;
        if let Some((index, reason)) = &placement.refused {
            // With a host, its line below says it.
            if placement.record.is_none() {
                new.preamble.push_str(&format!("# {reason}\n"));
            }
            refused_command = new.commands.get(*index).map(|step| step.command.clone());
            new.done.push(CheckStepResult {
                index: *index as u32,
                status: CheckState::Fail,
                duration_ms: 0,
                detail: Some(reason.clone()),
                host: None,
                peak_commit: None,
            });
            new.failed = Some(reason.clone());
        }
        // This PC's `max_heavy_jobs` slots and a check host's `slots`: the
        // rest wait in turn, behind any check already waiting.
        let max = self.journal.global_settings()?.max_heavy_jobs;
        // A check whose every step an earlier pass stands for runs nothing:
        // it never waits for a slot or for memory.
        let runs_any = new
            .commands
            .iter()
            .any(|step| step.kind != CheckStepKind::Merge && step.unchanged_since.is_none());
        // Only light commands run here (`Daemon::step_light`: marked
        // `[sambl light]` or a small expected peak): no heavy-job slot, and
        // only the commit floor plus their estimate to wait for (a check
        // that mixes light and heavy commands here takes the slot as a
        // whole); its commands on the check host keep their slot. A host
        // known down: its remote commands run here too, so they count as
        // commands here (not light).
        let runs = |step: &CheckCommand| {
            step.kind != CheckStepKind::Merge && step.unchanged_since.is_none()
        };
        let mut light_steps = Vec::with_capacity(new.commands.len());
        for step in &new.commands {
            light_steps.push(
                if new.failed.is_none() && !placement.falls_back && runs(step) && !step.remote {
                    self.step_light(&new.run_id, step, memory_limit)?
                } else {
                    None
                },
            );
        }
        let bys: Vec<Option<LightBy>> = light_steps
            .iter()
            .map(|light| light.map(|(by, _)| by))
            .collect();
        let no_slot = light_only(&new.commands, &bys);
        let pool = if no_slot.is_some() && placement.pool == Pool::Local {
            Pool::Light
        } else {
            placement.pool.clone()
        };
        // Its heaviest command's estimate: what its memory gate waits for
        // (a light check: its light commands here, the rest run on the host).
        let estimate = if no_slot.is_some() {
            light_steps
                .iter()
                .flatten()
                .map(|(_, estimate)| *estimate)
                .max()
                .flatten()
        } else {
            let commands: Vec<&str> = new
                .commands
                .iter()
                .filter(|step| runs(step))
                .map(|step| step.command.as_str())
                .collect();
            self.commands_estimate(
                &new.run_id,
                &commands,
                new.purpose == CheckPurpose::FinalVerification,
                memory_limit,
            )?
        };
        self.checks.estimates.insert(new.id.clone(), estimate);
        if no_slot.is_some() {
            self.checks.light.insert(new.id.clone());
        }
        // A check that waits for memory here holds the reserve: nothing new
        // passes it (`grant_slots`), light checks included.
        let reserve = if pool.is_here() && runs_any && new.failed.is_none() {
            self.local_reserve()?
        } else {
            None
        };
        let waiting_for = if let Some(blocked) = reserve {
            Some(reserve_text(&blocked.id, blocked.at))
        } else if pool == Pool::Light {
            self.start_light_memory_hold(
                &new.id,
                &new.run_id,
                new.attempt_id.as_deref(),
                "a light check",
                estimate,
            )?
        } else if new.failed.is_none()
            && runs_any
            && !(self.checks.slot_free(&pool, max)
                && self
                    .checks
                    .pools
                    .get(&pool)
                    .is_none_or(|slots| slots.waiting.is_empty()))
        {
            Some(self.slot_holder_text(&pool)?)
        } else if new.failed.is_none() && runs_any && pool == Pool::Local {
            // A slot is free, but its commands would run here: not while
            // they would not fit in memory (`pump_heavy_jobs` retries).
            self.start_memory_hold(
                &new.id,
                &new.run_id,
                new.attempt_id.as_deref(),
                "a check",
                estimate,
            )?
        } else {
            None
        };
        let check = Check {
            waiting_for: waiting_for.clone(),
            host_wait: None,
            no_slot: no_slot.clone(),
            id: new.id.clone(),
            run_id: new.run_id.clone(),
            purpose: new.purpose,
            stage_id: new.stage_id.clone(),
            attempt_id: new.attempt_id.clone(),
            level: new.level,
            mode: new.mode,
            commands: new.commands.clone(),
            skipped: new.skipped.clone(),
            commit: new.commit.clone(),
            repo_commits: new.repo_commits.clone(),
            trees: new.trees.clone(),
            full_requested: new.full_requested,
            timeout_secs: new.timeout.as_secs(),
            memory_limit,
            log_path: log_path.to_string_lossy().into_owned(),
            started_at: started_at.to_string(),
            started_by: new.started_by.clone(),
            status: CheckState::Running,
            finished_at: None,
            duration_ms: None,
            failing_command: None,
            last_lines: None,
            memory_limit_hit: None,
            checkout_changes: None,
            not_reusable: None,
            results: Vec::new(),
            remote: placement.record.clone(),
        };
        {
            let mut log = std::fs::File::create(&log_path).map_err(|error| {
                DaemonError::Rejected(format!("create {}: {error}", log_path.display()))
            })?;
            let _ = writeln!(
                log,
                "# check {} ({}) of {}, started by {}, time limit {}",
                check.id,
                check.purpose.as_str(),
                check.run_id.0,
                check.started_by,
                setup::human(new.timeout)
            );
            let _ = writeln!(log, "# step limits: {limits_text}");
            for (index, step) in new.commands.iter().enumerate() {
                if !step.limits.is_unset() {
                    let _ = writeln!(
                        log,
                        "# command {} `{}` has its own: {}",
                        index + 1,
                        crate::step_watch::short(&step.command),
                        limits.with_own(&step.limits).describe()
                    );
                }
            }
            let _ = write!(log, "{}", new.preamble);
            if let Some(remote) = &placement.record {
                let _ = writeln!(
                    log,
                    "# check host {}: {}",
                    remote.host,
                    match &remote.fallback {
                        Some(fallback) => fallback.clone(),
                        None => format!(
                            "{} of {} commands run there{}",
                            new.commands.iter().filter(|step| step.remote).count(),
                            new.commands
                                .iter()
                                .filter(|step| step.kind != CheckStepKind::Merge)
                                .count(),
                            match &placement.remote {
                                #[cfg(sambl_check_host)]
                                Some(job) if job.wait => "; while it cannot be used, this check waits for it (fallback wait)".to_string(),
                                #[cfg(sambl_check_host)]
                                Some(job) if job.target.fallback == CheckHostFallback::Wait && job.place == CheckWhere::Auto => match new.level {
                                    Some(level) => format!(
                                        "; at level {} this check runs here if it cannot be used (fallback wait covers levels above {})",
                                        level.as_str(),
                                        job.target.local_up_to.as_str()
                                    ),
                                    None => String::new(),
                                },
                                _ => String::new(),
                            }
                        ),
                    }
                );
            }
            if let Some(why) = &no_slot {
                let _ = writeln!(log, "# {why}");
            }
            if let Some(holder) = &waiting_for {
                if holder.starts_with(START_MEMORY_WAIT) || holder.starts_with(RESERVE_WAIT) {
                    let _ = writeln!(log, "# queued: {holder}");
                } else {
                    let _ = writeln!(log, "# queued: {holder}; starts once a slot is free");
                }
            }
        }
        tracing::info!(check = %check.id, run = %check.run_id.0, purpose = check.purpose.as_str(), steps = check.commands.len(), "check started");
        let mut seqs = vec![self.journal.append(&Event::CheckStarted {
            check: check.clone(),
        })?];
        if let Some(failed) = new.failed {
            let failing = refused_command.or_else(|| {
                new.commands
                    .iter()
                    .find(|step| step.kind == CheckStepKind::Merge)
                    .map(|step| step.command.clone())
            });
            let finish = CheckFinish {
                check_id: check.id.clone(),
                status: CheckState::Fail,
                finished_at: Self::now_millis().to_string(),
                duration_ms: Self::now_millis().saturating_sub(started_at),
                failing_command: failing,
                last_lines: Some(failed),
                log_path: check.log_path.clone(),
                memory_limit_hit: None,
                checkout_changes: None,
                not_reusable: None,
                results: new.done,
                remote: None,
            };
            seqs.push(self.journal.append(&Event::CheckFinished {
                finish: finish.clone(),
            })?);
            let mut done = check;
            done.finish(&finish);
            seqs.extend(self.after_check(&done)?);
            return Ok(seqs);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        let gate = Arc::new(Gate::default());
        let released = self.check_released(run.as_ref(), &new.bases)?;
        let stage = self.check_stage_bases(&new)?;
        self.checks.live.insert(
            check.id.clone(),
            Live {
                stop: Arc::clone(&stop),
                progress: Arc::clone(&progress),
                agent: new.agent.clone(),
                cancelled_by: None,
                gate: Arc::clone(&gate),
            },
        );
        let waiting = Waiting {
            job: CheckJob {
                id: check.id.clone(),
                steps: new.commands,
                timeout: new.timeout,
                log_path,
                turns: self.serving.then(|| Arc::clone(&self.checks.turns)),
                board: Arc::clone(&self.checks.turns),
                gate,
                budget: None,
                memory: None,
                cleanup: new.cleanup,
                out_dir: self.check_out_dir(run.as_ref(), &check.id),
                guard: match new.purpose {
                    CheckPurpose::FinalVerification => Some(Guard::Restore),
                    CheckPurpose::Attempt => Some(Guard::Report),
                    CheckPurpose::AfterLanding => None,
                },
                stop,
                progress,
                remote: placement.remote,
                awake: self.checks.awake.clone(),
                limits,
                here: if no_slot.is_some() {
                    Pool::Light
                } else {
                    Pool::Local
                },
                pool: pool.clone(),
                placed: placement.record,
                bases: new.bases,
                level: new.level.unwrap_or(TestLevel::Full),
                released,
                stage,
                trees: new.trees,
                evidence: new.evidence,
                recheck: new.recheck,
                tree_scratch: self.check_tree_scratch(),
                warm: Warm::Off(String::new()),
            },
            memory_limit,
            done: new.done,
        };
        if waiting_for.is_some() {
            tracing::info!(check = %check.id, pool = ?pool, "check waits for a slot");
            self.checks
                .pool(&pool)
                .waiting
                .push_back(Queued::New(Box::new(waiting)));
        } else {
            // A light check holds no slot, but its pool's holders count as
            // running here (`running_any`).
            self.checks.pool(&pool).holding.push(check.id.clone());
            self.launch_check(waiting)?;
        }
        if !self.serving {
            seqs.extend(self.apply_check_results()?);
        }
        Ok(seqs)
    }

    /// Run a check that holds a heavy-job slot: serving, on a thread of its
    /// own; otherwise inline (`apply_check_results` records it).
    fn launch_check(&mut self, waiting: Waiting) -> Result<(), DaemonError> {
        let Waiting {
            mut job,
            memory_limit,
            done,
        } = waiting;
        job.budget = self.memory_budget()?;
        let light = self.checks.light.contains(&job.id);
        job.memory = self.memory.check_job(&job.id, memory_limit, light);
        job.warm = self.warm_build(&self.journal.global_settings()?);
        // A heavy job: it gets its share of the commit above the floor.
        self.resize_heavy_jobs();
        let name = format!("sambl-{}", job.id);
        let finished = Arc::clone(&self.checks.finished);
        let work = move || {
            // A panic still reports: else the check stayed Running for good.
            let mut outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_job(&job)))
                    .unwrap_or_else(|_| Outcome {
                        status: CheckState::Fail,
                        failing: Some("the check's thread panicked".into()),
                        results: Vec::new(),
                        duration: Duration::ZERO,
                        checkout: None,
                        remote: None,
                        memory_hit: None,
                        not_reusable: None,
                    });
            let mut results = done;
            results.append(&mut outcome.results);
            outcome.results = results;
            finished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(Finished {
                    id: job.id.clone(),
                    outcome,
                });
        };
        if self.serving {
            std::thread::Builder::new()
                .name(name)
                .spawn(work)
                .map_err(|error| DaemonError::Rejected(format!("start check: {error}")))?;
        } else {
            work();
        }
        Ok(())
    }

    /// Why a check waits for a slot of `pool`, for people: the pool with
    /// its real limit and every holder, e.g. "all 3 remote slots of
    /// sambl@1.2.3.4 are in use (check-12, check-14, check-15)" or "the
    /// heavy-job slot of this PC (max_heavy_jobs 1) is in use (check-12:
    /// stage 'Build' (stage-3) of plan "Shop" (run-7))".
    fn slot_holder_text(&self, pool: &Pool) -> Result<String, DaemonError> {
        let slots = self.checks.pools.get(pool);
        let (max, slot, place) = match pool {
            // No slot: only memory holds a light check.
            Pool::Light => {
                return Ok(format!(
                    "{START_MEMORY_WAIT} (light checks take no heavy-job slot)"
                ))
            }
            Pool::Local => {
                let max = self.journal.global_settings()?.max_heavy_jobs;
                (
                    max,
                    "heavy-job slot",
                    format!("of this PC (max_heavy_jobs {max})"),
                )
            }
            Pool::Host(host_id) => {
                let destination = slots
                    .map(|slots| slots.label.clone())
                    .filter(|label| !label.is_empty())
                    .unwrap_or_else(|| host_id.clone());
                (
                    slots.map_or(1, |slots| slots.slots.max(1)),
                    "remote slot",
                    format!("of {destination}"),
                )
            }
        };
        let holding = slots.map(|slots| slots.holding.as_slice()).unwrap_or(&[]);
        let s = if max == 1 { "" } else { "s" };
        if max == 0 || holding.len() < max as usize {
            let count = if max > 1 {
                format!("{max} ")
            } else {
                String::new()
            };
            return Ok(format!(
                "checks queued before it go first for the {count}{slot}{s} {place}"
            ));
        }
        let holders = match holding {
            [id] => self.holder_text(id)?,
            _ => holding.join(", "),
        };
        Ok(if max == 1 {
            format!("the {slot} {place} is in use ({holders})")
        } else {
            format!("all {max} {slot}s {place} are in use ({holders})")
        })
    }

    /// The one check holding a slot, for people: "check-12: stage 'Build'
    /// (stage-3) of plan "Shop" (run-7)".
    fn holder_text(&self, id: &str) -> Result<String, DaemonError> {
        let Some(check) = self.journal.check(id)? else {
            return Ok(id.to_string());
        };
        let plan = self
            .run_by_id(&check.run_id)
            .map(|run| format!("plan \"{}\" ({})", run.title, run.id.0))
            .unwrap_or_else(|| format!("plan {}", check.run_id.0));
        let what = match (check.purpose, &check.stage_id) {
            (CheckPurpose::AfterLanding, _) => format!("the after-landing check of {plan}"),
            (_, Some(stage_id)) => {
                let title = self
                    .journal
                    .stage(&check.run_id, stage_id)?
                    .map(|stage| stage.title)
                    .unwrap_or_default();
                format!("stage '{title}' ({}) of {plan}", stage_id.0)
            }
            (_, None) => plan,
        };
        Ok(match &check.host_wait {
            Some(wait) => format!(
                "{id}: {what}, which waits for the check host: {}",
                wait.reason
            ),
            None => format!("{id}: {what}"),
        })
    }

    /// Journal where checks ran after all (a fallback, `Check::remote`) and
    /// raise the `check-host-key` item of a host whose key changed.
    fn journal_placements(&mut self) -> Result<Vec<u64>, DaemonError> {
        let placed = std::mem::take(
            &mut *self
                .checks
                .turns
                .placed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let mut seqs = Vec::new();
        for (id, remote, key_changed) in placed {
            let Some(mut check) = self.journal.check(&id)? else {
                continue;
            };
            if key_changed {
                seqs.push(self.journal.append(&Event::AttentionUpserted {
                    item: AttentionItem {
                        id: check_host_key_attention_id(),
                        label: format!(
                            "The check host {} offers a host key other than the pinned one, so checks do not run there (they run on this PC, or wait for it with fallback wait). If the host was rebuilt, test it and pin its new key (sambl check-host test, then pin); else someone may be in between.",
                            remote.host
                        ),
                        run_id: Some(check.run_id.clone()),
                        kind: Some(ATTENTION_CHECK_HOST_KEY.into()),
                        check_id: Some(check.id.clone()),
                        ..AttentionItem::default()
                    },
                })?);
            }
            if check.status == CheckState::Running && check.remote.as_ref() != Some(&remote) {
                check.remote = Some(remote);
                seqs.push(self.journal.append(&Event::CheckStarted { check })?);
            }
        }
        // Checks that wait for their check host, or no longer do.
        let waits = std::mem::take(
            &mut *self
                .checks
                .turns
                .waits
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for (id, wait) in waits {
            let Some(mut check) = self.journal.check(&id)? else {
                continue;
            };
            let waiting_for = wait
                .as_ref()
                .map(|wait| format!("the check host {} ({})", wait.host, wait.reason));
            if check.status == CheckState::Running
                && (check.host_wait != wait || check.waiting_for != waiting_for)
            {
                tracing::info!(check = %id, waiting = wait.is_some(), "check waits for its check host");
                check.host_wait = wait;
                check.waiting_for = waiting_for;
                seqs.push(self.journal.append(&Event::CheckStarted { check })?);
            }
        }
        Ok(seqs)
    }

    /// Free the slots of checks that ended or switched pools (queueing
    /// those in the pool they asked for, ahead of every check that has not
    /// started, behind started ones queued before them), end waiting checks
    /// that were stopped (their attempt ended, a cancel) as cancelled, and
    /// start or resume waiting checks while a slot of their pool is free;
    /// the rest name the holder.
    fn pump_heavy_jobs(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = self.journal_placements()?;
        seqs.extend(self.answer_oom_asks()?);
        seqs.extend(self.answer_memory_asks()?);
        let yielded = std::mem::take(
            &mut *self
                .checks
                .turns
                .yielded
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for (id, to) in yielded {
            for pool in self.checks.pools.values_mut() {
                pool.holding.retain(|holder| *holder != id);
            }
            tracing::info!(check = %id, pool = ?to, "check switches pools between commands");
            let waiting = &mut self.checks.pool(&to).waiting;
            let first_new = waiting
                .iter()
                .position(|queued| matches!(queued, Queued::New(_)))
                .unwrap_or(waiting.len());
            waiting.insert(first_new, Queued::Paused(id));
        }
        let live = &self.checks.live;
        let mut stopped = Vec::new();
        for pool in self.checks.pools.values_mut() {
            pool.holding.retain(|id| live.contains_key(id));
            // Stopped, or ended meanwhile: a paused check's thread ends it.
            let (gone, kept): (VecDeque<Queued>, VecDeque<Queued>) =
                std::mem::take(&mut pool.waiting)
                    .into_iter()
                    .partition(|queued| {
                        live.get(queued.id())
                            .is_none_or(|live| live.stop.load(Ordering::SeqCst))
                    });
            pool.waiting = kept;
            stopped.extend(gone);
        }
        for waiting in stopped {
            let Queued::New(waiting) = waiting else {
                continue;
            };
            self.forget_memory_hold(&waiting.job.id);
            append_log(
                &waiting.job.log_path,
                "\n# cancelled while waiting for a slot",
            );
            self.checks
                .finished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(Finished {
                    id: waiting.job.id.clone(),
                    outcome: Outcome {
                        status: CheckState::Cancelled,
                        failing: None,
                        results: waiting.done,
                        duration: Duration::ZERO,
                        checkout: None,
                        remote: None,
                        memory_hit: None,
                        not_reusable: None,
                    },
                });
        }
        seqs.extend(self.start_light_checks()?);
        let max = self.journal.global_settings()?.max_heavy_jobs;
        let pools: Vec<Pool> = self.checks.pools.keys().cloned().collect();
        // The light queue has no slots (`start_light_checks` above).
        for pool in pools.iter().filter(|pool| **pool != Pool::Light) {
            seqs.extend(self.grant_slots(pool, max)?);
        }
        Ok(seqs)
    }

    /// Give `pool`'s free slots to its queue (`queue_turns`): first come,
    /// first served, a check that fits passing one that waits for memory
    /// here until that one holds the reserve (`check_reserve_minutes`).
    /// Every check still waiting names what it waits for: memory for
    /// itself, a slot, or the reserve.
    fn grant_slots(&mut self, pool: &Pool, max: u32) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        let queue: Vec<(String, Option<bool>)> = self
            .checks
            .pools
            .get(pool)
            .map(|slots| {
                slots
                    .waiting
                    .iter()
                    .map(|queued| match queued {
                        Queued::Lent { id, fits } => (id.clone(), Some(*fits)),
                        queued => (queued.id().to_string(), None),
                    })
                    .collect()
            })
            .unwrap_or_default();
        // The reserve's check, kept while it is queued.
        let blocked = self
            .checks
            .pools
            .get(pool)
            .and_then(|slots| slots.blocked.clone())
            .filter(|blocked| queue.iter().any(|(id, _)| *id == blocked.id));
        let reserve = self.reserve_now(blocked.as_ref())?;
        let free = self.checks.free_slots(pool, max);
        let always = self.reserve_after()?.is_zero();
        let turns = queue_turns(
            &queue,
            free,
            match &reserve {
                _ if always => Reserve::Always,
                Some(blocked) => Reserve::Of(&blocked.id),
                None => Reserve::Off,
            },
            |id| {
                // Only this PC's commands wait for memory.
                if *pool != Pool::Local {
                    return Ok(None);
                }
                let Some(check) = self.journal.check(id)? else {
                    return Ok(None);
                };
                let estimate = self.checks.estimates.get(id).copied().flatten();
                self.start_memory_hold(
                    id,
                    &check.run_id,
                    check.attempt_id.as_deref(),
                    "a check",
                    estimate,
                )
            },
        )?;
        // The first check waiting for memory (here: its own, or lent).
        let first = queue
            .iter()
            .zip(&turns)
            .find(|(_, turn)| matches!(turn, Turn::Memory(_) | Turn::Lent))
            .map(|((id, _), _)| id.clone());
        let blocked = match (blocked, first) {
            (Some(blocked), _) => Some(blocked),
            (None, Some(id)) => Some(Blocked {
                id,
                since: self.checks.awake.now_ms(),
                at: Self::now_millis(),
            }),
            (None, None) => None,
        };
        self.checks.pool(pool).blocked = blocked.clone();
        let reserve = self.reserve_now(blocked.as_ref())?;
        // Starts first: the reasons below name the holders as they are now.
        let blocked_at = blocked
            .as_ref()
            .and_then(|blocked| queue.iter().position(|(id, _)| *id == blocked.id));
        for (at, ((id, _), turn)) in queue.iter().zip(&turns).enumerate() {
            if *turn != Turn::Start {
                continue;
            }
            let waiting = &mut self.checks.pool(pool).waiting;
            let Some(place) = waiting.iter().position(|queued| queued.id() == id) else {
                continue;
            };
            let Some(queued) = waiting.remove(place) else {
                continue;
            };
            // Backfill: it passes the check waiting for memory.
            let passed = blocked
                .as_ref()
                .filter(|_| blocked_at.is_some_and(|blocked_at| blocked_at < at))
                .map(|blocked| blocked.id.clone());
            self.checks.pool(pool).holding.push(id.clone());
            tracing::info!(check = %id, pool = ?pool, passed = ?passed, "check got a slot");
            if let Some(mut check) = self.journal.check(id)? {
                check.waiting_for = None;
                seqs.push(self.journal.append(&Event::CheckStarted { check })?);
            }
            match queued {
                Queued::New(waiting) => {
                    let line = match (pool, &passed) {
                        (Pool::Local | Pool::Light, Some(head)) => format!(
                            "# heavy-job slot free: starting ahead of {head}, which waits for memory (this check fits now)"
                        ),
                        (Pool::Local | Pool::Light, None) => {
                            "# heavy-job slot free: starting".to_string()
                        }
                        (Pool::Host(_), _) => "# remote slot free: starting".to_string(),
                    };
                    append_log(&waiting.job.log_path, &line);
                    self.launch_check(*waiting)?;
                }
                Queued::Paused(id) => {
                    if let Some(live) = self.checks.live.get(&id) {
                        live.gate.set(true);
                    }
                }
                // Its thread asks for memory again, and runs once it fits.
                Queued::Lent { .. } => {}
            }
        }
        let holder = self.slot_holder_text(pool)?;
        for ((id, _), turn) in queue.iter().zip(&turns) {
            let reason = match turn {
                Turn::Start | Turn::Lent => continue,
                Turn::Memory(why) => match &reserve {
                    Some(blocked) if blocked.id == *id => reserved_text(why, blocked.at),
                    _ => why.clone(),
                },
                // The check waiting for memory, now behind a check that
                // passed it: still its memory, with the reserve once held.
                Turn::Slot if blocked.as_ref().is_some_and(|blocked| blocked.id == *id) => {
                    let shown = self
                        .journal
                        .check(id)?
                        .and_then(|check| check.waiting_for)
                        .filter(|shown| shown.starts_with(START_MEMORY_WAIT));
                    match shown {
                        Some(shown) => {
                            let why = shown
                                .split_once("; reserved since ")
                                .map_or(shown.as_str(), |(why, _)| why);
                            match &reserve {
                                Some(blocked) => reserved_text(why, blocked.at),
                                None => why.to_string(),
                            }
                        }
                        None => holder.clone(),
                    }
                }
                Turn::Slot => holder.clone(),
                Turn::Reserve => match blocked.as_ref() {
                    Some(blocked) => reserve_text(&blocked.id, blocked.at),
                    None => holder.clone(),
                },
            };
            seqs.extend(self.show_waiting(id, &reason, true)?);
        }
        Ok(seqs)
    }

    /// `check_reserve_minutes`: how long a check may wait for memory while
    /// others pass it.
    fn reserve_after(&self) -> Result<Duration, DaemonError> {
        let minutes = self
            .journal
            .global_settings()?
            .check_reserve_minutes
            .unwrap_or(DEFAULT_CHECK_RESERVE_MINUTES);
        Ok(Duration::from_secs(u64::from(minutes) * 60))
    }

    /// `blocked` once it holds the reserve: it waited for memory for
    /// `check_reserve_minutes` (awake time) or that setting is 0.
    fn reserve_now(&self, blocked: Option<&Blocked>) -> Result<Option<Blocked>, DaemonError> {
        let Some(blocked) = blocked else {
            return Ok(None);
        };
        let after = self.reserve_after()?.as_millis() as u64;
        let waited = self.checks.awake.now_ms().saturating_sub(blocked.since);
        Ok((waited >= after).then(|| blocked.clone()))
    }

    /// The reserve of this PC's queue, when one holds now: no new check,
    /// light ones included, starts until its check does.
    fn local_reserve(&self) -> Result<Option<Blocked>, DaemonError> {
        let blocked = self
            .checks
            .pools
            .get(&Pool::Local)
            .and_then(|slots| slots.blocked.as_ref())
            .filter(|blocked| self.checks.is_waiting(&blocked.id));
        self.reserve_now(blocked)
    }

    /// Show why queued check `id` waits (`Check::waiting_for`), and log a
    /// memory or reserve wait once (`log`: its thread does not). A memory wait keeps its first numbers
    /// (no event per round) until the reserve starts or ends.
    fn show_waiting(&mut self, id: &str, reason: &str, log: bool) -> Result<Vec<u64>, DaemonError> {
        let Some(mut check) = self.journal.check(id)? else {
            return Ok(Vec::new());
        };
        if check.status != CheckState::Running {
            return Ok(Vec::new());
        }
        let shown = check.waiting_for.as_deref().unwrap_or_default();
        let memory = |text: &str| text.starts_with(START_MEMORY_WAIT);
        let same = shown == reason
            || (memory(shown)
                && memory(reason)
                && shown.ends_with(RESERVED) == reason.ends_with(RESERVED));
        if same {
            return Ok(Vec::new());
        }
        if log && (memory(reason) || reason.starts_with(RESERVE_WAIT)) {
            append_log(Path::new(&check.log_path), &format!("\n# queued: {reason}"));
        }
        check.waiting_for = Some(reason.to_string());
        Ok(vec![self.journal.append(&Event::CheckStarted { check })?])
    }

    /// Start each queued light check (`Pool::Light`) whose memory is free
    /// (`start_light_memory_hold`): it takes no heavy-job slot, so it
    /// neither waits for one nor holds one, and each starts on its own
    /// memory, not in turn. One still short shows why in its `waiting_for`
    /// and log (first numbers kept). A started one back from the check
    /// host carries on at once: its thread asks for its next command's
    /// memory (`answer_memory_asks`), as a started check, so a reserve does
    /// not hold it.
    fn start_light_checks(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        let queued: Vec<(String, bool)> = self
            .checks
            .pools
            .get(&Pool::Light)
            .map(|slots| {
                slots
                    .waiting
                    .iter()
                    .map(|queued| (queued.id().to_string(), matches!(queued, Queued::New(_))))
                    .collect()
            })
            .unwrap_or_default();
        for (id, new) in &queued {
            if *new {
                continue;
            }
            let waiting = &mut self.checks.pool(&Pool::Light).waiting;
            if let Some(at) = waiting.iter().position(|queued| queued.id() == id) {
                waiting.remove(at);
            }
            self.checks.pool(&Pool::Light).holding.push(id.clone());
            if let Some(live) = self.checks.live.get(id) {
                live.gate.set(true);
            }
        }
        let ids: Vec<String> = queued
            .into_iter()
            .filter(|(_, new)| *new)
            .map(|(id, _)| id)
            .collect();
        // A reserve holds: light checks do not pass it either.
        if let Some(blocked) = self.local_reserve()? {
            let reason = reserve_text(&blocked.id, blocked.at);
            for id in ids {
                seqs.extend(self.show_waiting(&id, &reason, true)?);
            }
            return Ok(seqs);
        }
        for id in ids {
            let Some(mut check) = self.journal.check(&id)? else {
                continue;
            };
            let estimate = self.checks.estimates.get(&id).copied().flatten();
            let held = self.start_light_memory_hold(
                &id,
                &check.run_id,
                check.attempt_id.as_deref(),
                "a light check",
                estimate,
            )?;
            if let Some(wait) = held {
                seqs.extend(self.show_waiting(&id, &wait, true)?);
                continue;
            }
            let waiting = &mut self.checks.pool(&Pool::Light).waiting;
            let Some(at) = waiting.iter().position(|queued| queued.id() == id) else {
                continue;
            };
            let Some(Queued::New(waiting)) = waiting.remove(at) else {
                continue;
            };
            self.checks.pool(&Pool::Light).holding.push(id.clone());
            tracing::info!(check = %id, "light check starts without a heavy-job slot");
            check.waiting_for = None;
            seqs.push(self.journal.append(&Event::CheckStarted { check })?);
            append_log(
                &waiting.job.log_path,
                "# memory free: starting (light commands only, no heavy-job slot)",
            );
            self.launch_check(*waiting)?;
        }
        Ok(seqs)
    }

    /// Where the steps of `new` run: with a check host, the steps that go
    /// there are marked (`CheckCommand::remote`), setup steps for the host
    /// added before them, and the pool of its first step chosen.
    fn place_check(
        &mut self,
        run: Option<&Run>,
        purpose: CheckPurpose,
        place: CheckWhere,
        new: &mut NewCheck,
    ) -> Placement {
        let here = Placement {
            remote: None,
            record: None,
            pool: Pool::Local,
            falls_back: false,
            refused: None,
        };
        let Some(run) = run else {
            return no_host(new, here, place, "the check has no plan, so no check host");
        };
        self.place_on_host(run, purpose, place, new, here)
    }

    /// `place_check` without a check host: the public build has none
    /// (a private-build part, build.rs).
    #[cfg(not(sambl_check_host))]
    fn place_on_host(
        &mut self,
        _run: &Run,
        _purpose: CheckPurpose,
        place: CheckWhere,
        new: &mut NewCheck,
        here: Placement,
    ) -> Placement {
        no_host(new, here, place, "this build of Sambl has no check host")
    }

    /// `place_check` with a plan: the workspace's check host, if any.
    #[cfg(sambl_check_host)]
    fn place_on_host(
        &mut self,
        run: &Run,
        purpose: CheckPurpose,
        place: CheckWhere,
        new: &mut NewCheck,
        here: Placement,
    ) -> Placement {
        let strict = place == CheckWhere::Remote;
        let settings = self.workspace_settings_of(run);
        let Some(target) = self.check_host_target(&settings) else {
            return no_host(
                new,
                here,
                place,
                "this workspace uses no check host (sambl workspace check-host show)",
            );
        };
        // The workspace's own parts: commands that stay here, setup
        // commands for the box.
        let own = settings.check_host.clone().unwrap_or_default();
        if place == CheckWhere::Local {
            return Placement {
                record: Some(CheckRemote {
                    host: target.destination.clone(),
                    fallback: Some("--where local: every command ran here".into()),
                }),
                ..here
            };
        }
        let repos: Vec<(String, PathBuf)> = if new.repos.is_empty() {
            vec![(String::new(), new.root.clone())]
        } else {
            new.repos.clone()
        };
        let mut job = check_host::RemoteJob {
            key: if purpose == CheckPurpose::AfterLanding {
                format!("after-landing-{}", target.ws)
            } else {
                check_host::checkout_key(&new.root)
            },
            // After-landing checkouts are new each time: their shared
            // remote one stays until unused (`trim`).
            local: (purpose != CheckPurpose::AfterLanding).then(|| new.root.clone()),
            target,
            states: Arc::clone(&self.checks.hosts),
            place,
            root: new.root.clone(),
            repos,
            local_setup: HashMap::new(),
            workspace_id: settings.workspace_id.clone(),
            run_id: run.id.clone(),
            wait: false,
        };
        let mut remote_repos: Vec<String> = Vec::new();
        for step in &mut new.commands {
            if step.kind == CheckStepKind::Test
                && step.unchanged_since.is_none()
                && !check_host::runs_locally(&own.local_commands, &step.command)
                && job.rel_dir(&step.dir).is_some()
            {
                step.remote = true;
                if !remote_repos.contains(&step.repo) {
                    remote_repos.push(step.repo.clone());
                }
            }
        }
        // --where remote: a setup step goes to the host with the check,
        // even when its repo has no command there.
        if strict {
            for step in &new.commands {
                if step.kind == CheckStepKind::Setup
                    && step.unchanged_since.is_none()
                    && job.rel_dir(&step.dir).is_some()
                    && !remote_repos.contains(&step.repo)
                {
                    remote_repos.push(step.repo.clone());
                }
            }
        }
        // --where remote: a command that would run here is refused, and
        // the check fails before running anything.
        let refuse = |new: &NewCheck, job: &check_host::RemoteJob| {
            let index = new.commands.iter().position(|step| {
                step.kind != CheckStepKind::Merge && step.unchanged_since.is_none() && !step.remote
            })?;
            let step = &new.commands[index];
            let why = match check_host::local_pattern(&own.local_commands, &step.command) {
                Some(pattern) => format!(
                    "it is on the workspace's local-only list (pattern `{pattern}`, sambl workspace check-host show): run it without --where remote, or take it off that list"
                ),
                None if job.rel_dir(&step.dir).is_none() => format!(
                    "it runs in {}, outside the checkout the check host syncs",
                    step.dir
                ),
                None => "it would run on this PC".to_string(),
            };
            let (index, reason) = refusal(new, index, &why);
            Some(Placement {
                record: Some(CheckRemote {
                    host: job.target.destination.clone(),
                    fallback: Some(reason.clone()),
                }),
                refused: Some((index, reason)),
                remote: None,
                pool: Pool::Local,
                falls_back: false,
            })
        };
        if remote_repos.is_empty() {
            return match refuse(new, &job) {
                Some(refused) if strict => refused,
                _ => here,
            };
        }
        // Dependencies on the host: its setup command for the repo, else
        // the workspace's. A setup step the check has anyway goes there
        // too; one added for the host is skipped after a fallback.
        let host_setup = |repo: &str| {
            own.setup_commands
                .iter()
                .find(|setup| setup.repo == repo)
                .map(|setup| setup.command.clone())
        };
        let workspace_setup = |repo: &str| {
            settings
                .setup_commands
                .iter()
                .find(|setup| setup.repo == repo && !setup.command.trim().is_empty())
                .map(|setup| setup.command.trim().to_string())
        };
        let mut added = Vec::new();
        for repo in &remote_repos {
            if let Some(step) = new
                .commands
                .iter_mut()
                .find(|step| step.kind == CheckStepKind::Setup && step.repo == *repo)
            {
                // Its repo has commands that run: so does its setup.
                step.unchanged_since = None;
                job.local_setup
                    .insert(repo.clone(), Some(step.command.clone()));
                if let Some(command) = host_setup(repo) {
                    step.command = command;
                }
                step.remote = true;
                continue;
            }
            let Some(command) = host_setup(repo).or_else(|| workspace_setup(repo)) else {
                continue;
            };
            let Some(dir) = repo_dir_in(&new.root, &new.repos, repo) else {
                continue;
            };
            job.local_setup.insert(repo.clone(), None);
            added.push(CheckCommand {
                repo: repo.clone(),
                command,
                dir: dir.to_string_lossy().into_owned(),
                kind: CheckStepKind::Setup,
                remote: true,
                unchanged_since: None,
                knowledge: None,
                limits: CommandLimits::default(),
                inputs: Vec::new(),
                light: false,
            });
        }
        if !added.is_empty() {
            let at = new
                .commands
                .iter()
                .position(|step| step.kind != CheckStepKind::Merge)
                .unwrap_or(new.commands.len());
            new.commands.splice(at..at, added);
        }
        if strict {
            if let Some(refused) = refuse(new, &job) {
                return refused;
            }
        }
        let host_pool = Pool::Host(job.target.host_id.clone());
        {
            let label = job.target.destination.clone();
            let slots = job.target.slots;
            let pool = self.checks.pool(&host_pool);
            pool.label = label;
            pool.slots = slots;
        }
        // Known not to work now: start in the local pool. A host that is
        // not set up yet (no pinned key, no ssh) is never waited for.
        let unset = if job.target.host_key.is_none() {
            Some(format!(
                "no host key of {} is pinned",
                job.target.destination
            ))
        } else {
            job.target.ssh_program.as_ref().err().cloned()
        };
        let known = unset
            .clone()
            .or_else(|| self.checks.hosts.known_down(&job.target.host_id));
        // Fallback wait: a check above the level that may run here waits
        // for the host, in its pool, instead of running here.
        job.wait = place == CheckWhere::Auto && unset.is_none() && job.target.waits_for(new.level);
        let first_remote = new
            .commands
            .iter()
            .find(|step| step.kind != CheckStepKind::Merge && step.unchanged_since.is_none())
            .is_some_and(|step| step.remote);
        let pool = if first_remote && (known.is_none() || place == CheckWhere::Remote || job.wait) {
            host_pool
        } else {
            Pool::Local
        };
        // A remote check queued: the host is in use, and boots while the
        // check waits for its slot (`PowerOn::Auto`).
        self.checks.hosts.power.touch(&job.target.host_id);
        if known.is_none() && job.target.power.as_ref().is_some_and(|power| !power.ask()) {
            check_host::power::power_up_later(Arc::clone(&self.checks.hosts), job.target.clone());
        }
        Placement {
            record: Some(CheckRemote {
                host: job.target.destination.clone(),
                fallback: None,
            }),
            falls_back: known.is_some() && place != CheckWhere::Remote && !job.wait,
            remote: Some(job),
            pool,
            refused: None,
        }
    }

    /// Record the checks that finished, then act on them: a final
    /// verification passes its stage or starts its agent; an after-landing
    /// failure raises attention. Their heavy-job slots go to waiting checks.
    pub fn apply_check_results(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        loop {
            if self.checks.has_turns() {
                seqs.extend(self.pump_heavy_jobs()?);
            }
            // A check run inline (not serving) ends at once: go round again.
            match self.apply_finished_checks()? {
                Some(applied) => seqs.extend(applied),
                None => return Ok(seqs),
            }
        }
    }

    /// Tell the checks whose command just failed here whether the
    /// machine's memory was the cause ([`crate::memory::env_oom`]): a hit
    /// of the check's jobs read while the free commit was under the heavy
    /// floor, or at a limit lowered below its cap. Such a check waits for
    /// memory and runs the command again, held until the free commit
    /// covered the heavy floor plus more than the limit it was refused at
    /// for the retry's settle time (`hold_memory_retry`); its hit is used
    /// up. Refused again (or out of retries), it fails for the
    /// environment, with the numbers ([`crate::memory::env_failure`]).
    fn answer_oom_asks(&mut self) -> Result<Vec<u64>, DaemonError> {
        use crate::memory::OomAnswer;
        let asks = std::mem::take(
            &mut *self
                .checks
                .turns
                .oom_asks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        if asks.is_empty() {
            return Ok(Vec::new());
        }
        // The hits the watch read meanwhile.
        let seqs = self.report_memory_limits()?;
        let floors = self.current_floors()?;
        for (id, retries, step_retried) in asks {
            let hit = self.memory.check_hit(&id);
            let machine = crate::memory::env_oom(
                hit.as_ref().map(|(hit, _, _)| hit),
                hit.as_ref().map_or(0, |(_, cap, _)| *cap),
                hit.as_ref().and_then(|(_, _, free)| *free),
                &floors,
            );
            let answer = match &hit {
                Some((hit, _, free)) if machine => {
                    if step_retried || retries >= crate::memory::MAX_OOM_RETRIES {
                        let why = crate::memory::env_failure(
                            hit,
                            *free,
                            &floors,
                            if step_retried { 2 } else { 1 },
                        );
                        tracing::warn!(
                            check = %id,
                            image = %hit.image,
                            limit = hit.limit,
                            free_at_hit = ?free,
                            retries,
                            memory = %self.memory.state(),
                            "a check command ran out of memory near the commit floor again: failed for the environment"
                        );
                        OomAnswer::Environment(why)
                    } else {
                        let at_least = crate::memory::retry_estimate(hit.limit);
                        tracing::warn!(
                            check = %id,
                            image = %hit.image,
                            limit = hit.limit,
                            free_at_hit = ?free,
                            retries,
                            at_least,
                            memory = %self.memory.state(),
                            "a check command ran out of memory near the commit floor: it waits for memory and runs again"
                        );
                        if let Some(check) = self.journal.check(&id)? {
                            let reason = format!(
                                "{}, held before retry {} of a command refused memory at {}",
                                crate::memory::START_MEMORY_WAIT,
                                retries + 1,
                                crate::memory::size(hit.limit)
                            );
                            self.hold_memory_retry(&id, &check.run_id, retries + 1, &reason);
                        }
                        OomAnswer::Retry { at_least }
                    }
                }
                _ => OomAnswer::Code,
            };
            if machine {
                self.memory.clear_check_hit(&id);
            }
            self.checks
                .turns
                .oom_answers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(id, answer);
        }
        Ok(seqs)
    }

    /// Tell the checks about to run a command here whether it fits now
    /// (`start_memory_hold` with that command's estimate, or what a retry
    /// needs when more): `None`, or why it waits. The first wait shows in
    /// the check's `waiting_for` (its first numbers kept), cleared once it
    /// runs.
    fn answer_memory_asks(&mut self) -> Result<Vec<u64>, DaemonError> {
        let asks = std::mem::take(
            &mut *self
                .checks
                .turns
                .memory_asks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let mut seqs = Vec::new();
        for (id, index, at_least) in asks {
            let Some(mut check) = self.journal.check(&id)? else {
                continue;
            };
            // A light command (`[sambl light]` or a small expected peak)
            // waits only for the commit floor plus its estimate, whatever
            // else the check runs.
            let light = match check.commands.get(index) {
                Some(step) => self
                    .step_light(&check.run_id, step, check.memory_limit)?
                    .map(|(_, estimate)| estimate),
                None => None,
            };
            let estimate = match (light, check.commands.get(index)) {
                (Some(estimate), _) => estimate,
                (None, Some(step)) => self.command_estimate(
                    &check.run_id,
                    &step.command,
                    check.purpose == CheckPurpose::FinalVerification,
                    check.memory_limit,
                )?,
                (None, None) => None,
            };
            // A retry needs more than the limit it was refused at, even
            // with the estimate setting at 0.
            let estimate = match (estimate, at_least) {
                (estimate, 0) => estimate,
                (estimate, at_least) => Some(estimate.unwrap_or(0).max(at_least)),
            };
            let wait = if light.is_some() {
                self.start_light_memory_hold(
                    &id,
                    &check.run_id,
                    check.attempt_id.as_deref(),
                    "a light check command",
                    estimate,
                )?
            } else {
                self.start_memory_hold(
                    &id,
                    &check.run_id,
                    check.attempt_id.as_deref(),
                    "a check command",
                    estimate,
                )?
            };
            let wait = self.lend_slot(&id, wait)?;
            if wait.is_none() {
                // Its job keeps its cap for a light command (never the
                // share left at the heavy floor), a heavy share otherwise.
                // A light check's remote command run here after a fallback
                // is heavy.
                let light = light.is_some()
                    || (self.checks.light.contains(&id)
                        && check.commands.get(index).is_some_and(|step| !step.remote));
                self.memory.set_check_light(&id, light);
                self.resize_heavy_jobs();
            }
            let shown = check
                .waiting_for
                .as_deref()
                .is_some_and(|shown| shown.starts_with(START_MEMORY_WAIT));
            match &wait {
                // Its first numbers kept; the reserve's check says so.
                Some(wait) if wait.starts_with(START_MEMORY_WAIT) => {
                    let wait = match self.local_reserve()? {
                        Some(blocked) if blocked.id == id => reserved_text(wait, blocked.at),
                        _ => wait.clone(),
                    };
                    seqs.extend(self.show_waiting(&id, &wait, false)?);
                }
                // A lent check waiting for a slot: `grant_slots` shows it.
                Some(_) => {}
                None if shown && check.status == CheckState::Running => {
                    check.waiting_for = None;
                    seqs.push(self.journal.append(&Event::CheckStarted { check })?);
                }
                None => {}
            }
            self.checks
                .turns
                .memory_answers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(id, wait);
        }
        Ok(seqs)
    }

    /// Lend or take back check `id`'s slot of this PC around the memory
    /// wait of its next command (`wait`, the answer so far). Waiting, a
    /// holder lends its slot (`Queued::Lent`, first in the queue): a check
    /// that fits may run in it meanwhile (`grant_slots`). A lent check whose
    /// memory fits waits for a slot again (the answer says so), which
    /// `grant_slots` hands it ahead of every check that has not started.
    fn lend_slot(&mut self, id: &str, wait: Option<String>) -> Result<Option<String>, DaemonError> {
        let local = self.checks.pool(&Pool::Local);
        let lent = local.waiting.iter_mut().find_map(|queued| match queued {
            Queued::Lent { id: lent, fits } if lent.as_str() == id => Some(fits),
            _ => None,
        });
        if let Some(fits) = lent {
            *fits = wait.is_none();
            if wait.is_some() {
                return Ok(wait);
            }
            return Ok(Some(format!(
                "waiting: a heavy-job slot (its memory fits): {}",
                self.slot_holder_text(&Pool::Local)?
            )));
        }
        let Some(wait) = wait else {
            return Ok(None);
        };
        let Some(at) = local.holding.iter().position(|holder| holder == id) else {
            return Ok(Some(wait));
        };
        local.holding.remove(at);
        let first = local
            .waiting
            .iter()
            .position(|queued| !matches!(queued, Queued::Lent { .. }))
            .unwrap_or(local.waiting.len());
        local.waiting.insert(
            first,
            Queued::Lent {
                id: id.to_string(),
                fits: false,
            },
        );
        tracing::info!(check = %id, "check lends its heavy-job slot while its next command waits for memory");
        if let Some(check) = self.journal.check(id)? {
            append_log(
                Path::new(&check.log_path),
                "\n# its next command waits for memory: it lends its heavy-job slot meanwhile (a check that fits now may run in it) and gets the next slot once its own memory fits",
            );
        }
        Ok(Some(wait))
    }

    /// Record the checks whose threads ended; `None` when none had.
    fn apply_finished_checks(&mut self) -> Result<Option<Vec<u64>>, DaemonError> {
        let finished = std::mem::take(
            &mut *self
                .checks
                .finished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        if finished.is_empty() {
            return Ok(None);
        }
        // Routes memory hits of the checks' jobs too.
        let mut seqs = self.report_memory_limits()?;
        for Finished { id, outcome } in finished {
            let live = self.checks.live.remove(&id);
            // Its slot is free (`pump_heavy_jobs` hands it on).
            for pool in self.checks.pools.values_mut() {
                pool.holding.retain(|holder| *holder != id);
            }
            let hit = self.memory.forget_check(&id);
            self.checks.estimates.remove(&id);
            self.checks.light.remove(&id);
            self.forget_memory_hold(&id);
            // Its share goes to the heavy jobs still running.
            self.resize_heavy_jobs();
            let Some(check) = self.journal.check(&id)? else {
                continue;
            };
            // What each command committed: its next estimate.
            for result in &outcome.results {
                if let (Some(peak), Some(step)) = (
                    result.peak_commit,
                    check.commands.get(result.index as usize),
                ) {
                    self.record_command_peak(&check.run_id, &step.command, peak);
                }
            }
            if check.status.finished() {
                continue;
            }
            let memory_limit_hit = outcome.memory_hit.clone().or(hit.map(|(hit, cap)| {
                let image = if hit.image.is_empty() {
                    "a process".to_string()
                } else {
                    format!("`{}`", hit.image)
                };
                // Below its own cap: lowered to keep the commit floor free.
                let which = if cap == 0 || hit.limit < cap {
                    format!(
                        "the check's {} memory limit, lowered because the machine was near its commit floor,",
                        crate::memory::size(hit.limit)
                    )
                } else {
                    format!("the check's {} memory cap", crate::memory::size(hit.limit))
                };
                format!(
                    "{image} (pid {}) hit {which} (peak commit {}); Windows refused the allocation, so that command probably failed with an out-of-memory error",
                    hit.pid,
                    crate::memory::size(hit.peak_commit)
                )
            }));
            let mut last_lines = setup::tail_chars(Path::new(&check.log_path), TAIL_CHARS);
            if let Some(by) = live.and_then(|live| live.cancelled_by) {
                last_lines.push_str(&format!("\n# cancelled by {by}"));
            }
            let finish = CheckFinish {
                check_id: id.clone(),
                status: outcome.status,
                finished_at: Self::now_millis().to_string(),
                duration_ms: outcome.duration.as_millis() as u64,
                failing_command: outcome.failing,
                last_lines: (!last_lines.is_empty()).then_some(last_lines),
                log_path: check.log_path.clone(),
                memory_limit_hit,
                checkout_changes: outcome.checkout,
                not_reusable: outcome.not_reusable,
                results: outcome.results,
                remote: outcome.remote,
            };
            tracing::info!(check = %id, status = finish.status.as_str(), ms = finish.duration_ms, "check finished");
            seqs.push(self.journal.append(&Event::CheckFinished {
                finish: finish.clone(),
            })?);
            let mut done = check;
            done.finish(&finish);
            self.record_passes(&done);
            seqs.extend(self.after_check(&done)?);
        }
        Ok(Some(seqs))
    }

    /// What a finished check leads to.
    fn after_check(&mut self, check: &Check) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = match check.purpose {
            // A cloud attempt's intake check moves its attempt on.
            CheckPurpose::Attempt => self.cloud_intake_checked(check)?,
            CheckPurpose::FinalVerification => self.verify_check_finished(check)?,
            CheckPurpose::AfterLanding => self.after_landing_finished(check)?,
        };
        seqs.extend(self.notify_check_failed(check)?);
        Ok(seqs)
    }

    /// Stop checks whose reason went away: an attempt that ended, a verify
    /// stage no longer running.
    pub(crate) fn stop_orphaned_checks(&mut self) {
        // Every poll while a check runs: read the live checks and their
        // attempts by id, never every check and attempt ever made.
        for (id, live) in &self.checks.live {
            let Ok(Some(check)) = self.journal.check(id) else {
                continue;
            };
            let orphaned = match check.purpose {
                CheckPurpose::Attempt => {
                    let attempt = match &check.attempt_id {
                        Some(attempt_id) => match self.journal.attempt(attempt_id) {
                            Ok(attempt) => attempt,
                            Err(_) => continue,
                        },
                        None => None,
                    };
                    !attempt.is_some_and(|attempt| {
                        matches!(
                            attempt.status,
                            AttemptStatus::Created | AttemptStatus::Running
                        )
                    })
                }
                CheckPurpose::FinalVerification => check.stage_id.as_ref().is_none_or(|stage| {
                    self.journal
                        .stage(&check.run_id, stage)
                        .ok()
                        .flatten()
                        .is_none_or(|stage| stage.status != StageStatus::Running)
                }),
                CheckPurpose::AfterLanding => false,
            };
            if orphaned {
                live.stop.store(true, Ordering::SeqCst);
            }
        }
    }

    /// On open: running checks died with the previous daemon. Each ends as
    /// `interrupted`; a Verify plan stage it was running goes back to the
    /// queue, so it runs again; a leftover after-landing checkout goes.
    pub(crate) fn interrupt_checks(&mut self) -> Result<(), DaemonError> {
        let now = Self::now_millis();
        let mut on_hosts = Vec::new();
        // The commands' last peaks, for their estimates (`memory`).
        let workspaces: HashMap<RunId, String> = self
            .journal
            .runs()?
            .into_iter()
            .map(|run| (run.id.clone(), workspace_key(&run.root, &run.id)))
            .collect();
        for check in self.journal.checks()? {
            if let Some(workspace) = workspaces.get(&check.run_id) {
                for result in &check.results {
                    if let (Some(peak), Some(step)) = (
                        result.peak_commit,
                        check.commands.get(result.index as usize),
                    ) {
                        self.memory.record_peak(workspace, &step.command, peak);
                    }
                }
            }
            if check.status != CheckState::Running {
                continue;
            }
            if check.commands.iter().any(|step| step.remote) {
                on_hosts.push(check.run_id.clone());
            }
            // Why it ends here, in its log and its last lines: else the log
            // stops mid-command (check-394486, -394540 and -394674 at one
            // restart).
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .append(true)
                .open(&check.log_path)
            {
                let _ = writeln!(
                    file,
                    "\n# interrupted: the daemon running this check stopped (a restart, a crash or this PC shutting down); the new one started at {}. Its commands stopped with it, on the check host too. Run it again: sambl check rerun --check {}",
                    crate::restart_notice::clock_time(now),
                    check.id
                );
            }
            let finish = CheckFinish {
                check_id: check.id.clone(),
                status: CheckState::Interrupted,
                finished_at: now.to_string(),
                duration_ms: now.saturating_sub(ms(&check.started_at)),
                failing_command: None,
                last_lines: Some(setup::tail_chars(Path::new(&check.log_path), TAIL_CHARS))
                    .filter(|lines| !lines.is_empty()),
                log_path: check.log_path.clone(),
                memory_limit_hit: None,
                checkout_changes: None,
                not_reusable: None,
                results: Vec::new(),
                remote: None,
            };
            tracing::info!(check = %check.id, "check interrupted by the restart");
            self.journal.append(&Event::CheckFinished { finish })?;
            let out_dir = self.check_out_dir(self.run_by_id(&check.run_id).as_ref(), &check.id);
            if out_dir.exists() {
                let _ = std::fs::remove_dir_all(&out_dir);
            }
            if check.purpose == CheckPurpose::AfterLanding {
                let mut dirs: Vec<&str> = check
                    .commands
                    .iter()
                    .map(|step| step.dir.as_str())
                    .collect();
                dirs.dedup();
                for dir in dirs {
                    let path = Path::new(dir);
                    if path.exists() {
                        let repo = worktrees::owning_repo(path);
                        let _ = worktrees::prune_checkout(repo.as_deref(), path);
                    }
                }
            }
            let Some(stage_id) = &check.stage_id else {
                continue;
            };
            if check.purpose != CheckPurpose::FinalVerification {
                continue;
            }
            let Ok(stage) = self.stage_for_run(&check.run_id, stage_id) else {
                continue;
            };
            if stage.status == StageStatus::Running
                && self.active_attempt(&check.run_id, stage_id)?.is_none()
            {
                self.journal.append(&Event::StageUpdated {
                    run_id: check.run_id.clone(),
                    stage_id: stage_id.clone(),
                    status: StageStatus::Queued,
                    progress: 0.0,
                    done_items: 0,
                    total_items: 0,
                })?;
            }
        }
        // Their remote commands died with the ssh that ran them (the
        // lifeline); stop any left over all the same.
        self.reap_check_hosts(&on_hosts);
        Ok(())
    }

    /// A message from the daemon, delivered like any other.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_message(
        &mut self,
        run_id: &RunId,
        to: String,
        message_type: &str,
        subject: String,
        body: String,
        stage_id: Option<StageId>,
        attention_id: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: run_id.clone(),
            from: "daemon".into(),
            to,
            message_type: message_type.into(),
            subject,
            body,
            stage_id,
            attempt_id: None,
            created_at: Self::now_millis().to_string(),
            attention_id,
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

    // ------------------------------------------------------------------
    // Commands
    // ------------------------------------------------------------------

    /// `CheckStart`: a check of a worker's attempt. Returns the check, and
    /// whether an identical running one was returned instead.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_attempt_check(
        &mut self,
        run_id: &RunId,
        attempt_id: &str,
        agent_id: &AgentId,
        level: Option<TestLevel>,
        final_verification: bool,
        given: Vec<String>,
        timeout_secs: Option<u64>,
        place: CheckWhere,
        limits: CommandLimits,
        no_reuse: bool,
    ) -> Result<(String, bool, Vec<u64>), DaemonError> {
        let reject = DaemonError::Rejected;
        // Hashed outside the lock for this request, if it came that way.
        let staged = self.checks.staged_trees.take();
        if !limits.is_unset() && given.iter().all(|command| command.trim().is_empty()) {
            return Err(reject(
                "--no-output-minutes and --command-limit-minutes apply to --commands; give a test-commands entry's command its own with a leading [sambl no-output=<minutes> command-limit=<minutes>]".into(),
            ));
        }
        limits.validate().map_err(reject)?;
        let attempt = self.worker_attempt(run_id, attempt_id, agent_id)?;
        let run = self
            .run_by_id(run_id)
            .ok_or_else(|| reject(format!("unknown run {}", run_id.0)))?;
        let stage = self.stage_for_run(run_id, &attempt.stage_id)?;
        let testing = self.effective_testing_of(&run)?;
        let level = level.unwrap_or_else(|| {
            attempt
                .test_level
                .as_ref()
                .map(|level| level.level)
                .unwrap_or_else(|| AttemptTestLevel::of(&stage, &testing).level)
        });
        let (root, repos) = self.attempt_check_checkout(run_id, &attempt);
        let mut skipped = Vec::new();
        let mut commands: Vec<CheckCommand> = if !given.is_empty() {
            let given: Vec<String> = given
                .iter()
                .map(|command| command.trim().to_string())
                .filter(|command| !command.is_empty())
                .collect();
            if given.len() > GIVEN_COMMANDS_MAX {
                return Err(reject(format!(
                    "a check runs at most {GIVEN_COMMANDS_MAX} commands"
                )));
            }
            if let Some(bad) = given.iter().find(|command| command.contains(['\n', '\r'])) {
                return Err(reject(format!("check commands are one line each: {bad:?}")));
            }
            if given
                .iter()
                .any(|command| command.chars().count() > GIVEN_COMMAND_CHARS)
            {
                return Err(reject(format!(
                    "a check command is longer than {GIVEN_COMMAND_CHARS} characters"
                )));
            }
            // A command's own `[sambl ...]` limits beat the flags'.
            let given: Vec<(CommandAnnotation, String)> = given
                .iter()
                .map(|command| {
                    parse_command_annotation(command)
                        .map(|(marks, bare)| {
                            let limits = marks.limits.or(limits);
                            (CommandAnnotation { limits, ..marks }, bare.to_string())
                        })
                        .map_err(|error| reject(format!("`{command}`: {error}")))
                })
                .collect::<Result<_, _>>()?;
            if let Some((command, name)) = given
                .iter()
                .find_map(|(_, command)| placeholder_in(command).map(|name| (command, name)))
            {
                return Err(reject(format!(
                    "`{command}` still has the placeholder {name}; fill it in"
                )));
            }
            let entries = self.test_command_sets(&run, None)?;
            given
                .into_iter()
                .map(|(own, command)| {
                    let listing = knowledge_listing(&entries, &command);
                    // Its own inputs, else those of the entry that lists it;
                    // light when either marks it.
                    let declared = match (&listing, own.inputs.is_empty()) {
                        (Some((_, listed)), true) => listed.inputs.clone(),
                        _ => own.inputs,
                    };
                    let light =
                        own.light || listing.as_ref().is_some_and(|(_, listed)| listed.light);
                    CheckCommand {
                        repo: String::new(),
                        knowledge: listing.map(|(version, _)| version),
                        command,
                        dir: root.to_string_lossy().into_owned(),
                        kind: CheckStepKind::Test,
                        remote: false,
                        unchanged_since: None,
                        limits: own.limits,
                        inputs: check_inputs::resolve_inputs(
                            &declared,
                            &root.join(check_inputs::AREAS_FILE),
                        ),
                        light,
                    }
                })
                .collect()
        } else if final_verification {
            let planned = self.final_commands(&run, &testing, &root, &repos)?;
            skipped = planned.skipped;
            planned.commands
        } else {
            let stage_repos = (run.workspace_repos.is_some() && !stage.repos.is_empty())
                .then_some(stage.repos.as_slice());
            let entries = self.test_command_sets(&run, stage_repos)?;
            let planned =
                Self::place_commands(&entries, |commands| commands.runs_at(level), &root, &repos);
            if planned.skipped.iter().any(|note| note.contains("uses {")) {
                let listed: Vec<&str> = planned
                    .skipped
                    .iter()
                    .filter(|note| note.contains("uses {"))
                    .map(String::as_str)
                    .collect();
                return Err(reject(format!(
                    "the {} test commands of this workspace use placeholders only you can fill in: {}. Run them filled in: sambl check run --level {} --commands '<command>' [--commands '<command>' ...]",
                    level.as_str(),
                    listed.join(", "),
                    level.as_str()
                )));
            }
            skipped = planned.skipped;
            planned.commands
        };
        if commands.is_empty() {
            let what = if final_verification {
                "for the final verification".to_string()
            } else {
                format!("at level {}", level.as_str())
            };
            return Err(reject(format!(
                "this workspace has no test commands {what}; pass them with --commands '<command>', and propose them: sambl workspace knowledge propose --section test-commands ..."
            )));
        }
        let running: Vec<Check> = self
            .journal
            .checks_of_run(run_id)?
            .into_iter()
            .filter(|check| {
                check.status == CheckState::Running
                    && check.attempt_id.as_deref() == Some(attempt_id)
            })
            .collect();
        if let Some(same) = running.iter().find(|check| {
            check
                .commands
                .iter()
                .map(|step| &step.command)
                .eq(commands.iter().map(|step| &step.command))
        }) {
            return Ok((same.id.clone(), true, Vec::new()));
        }
        if let Some(other) = running.first() {
            return Err(reject(format!(
                "{} is still running for this attempt: wait for it with `sambl check status --check {} --wait`, or stop it with `sambl check cancel --check {}`",
                other.id, other.id, other.id
            )));
        }
        // Commands an earlier pass at these trees stands for are not run.
        let dirs = Self::check_tree_dirs(&run, &root, &repos);
        let mut now_repos = match staged {
            Some(staged) if staged.attempt_id == attempt_id && staged.dirs == dirs => staged.repos,
            _ => work_trees(
                &dirs,
                &format!("start-{attempt_id}"),
                &self.check_tree_scratch(),
            ),
        };
        // Commands that declare inputs key on their ids (listed outside the
        // lock when it came that way; a no-op then).
        if check_inputs::wanted(&commands) {
            check_inputs::list_repos(&mut now_repos, &dirs);
        }
        check_inputs::fill_inputs(&mut commands, &now_repos);
        let full = if no_reuse {
            Some("sambl check run --no-reuse".to_string())
        } else if final_verification
            && testing.final_verification_scope.value == FinalVerificationScope::Full
        {
            Some(format!(
                "incremental verification is off (final_verification_scope full, {})",
                testing.final_verification_scope.source.as_str()
            ))
        } else {
            None
        };
        self.load_pass_index()?;
        let workspace = workspace_key(&run.root, &run.id);
        let releases = self.release_evidence(&workspace)?;
        let decided = verify_reuse::decide(
            &mut commands,
            &now_repos,
            &verify_reuse::Reuse {
                index: &self.checks.passes,
                workspace: &workspace,
                level: if final_verification {
                    TestLevel::Full
                } else {
                    level
                },
                now: Self::now_millis(),
                full: full.as_deref(),
                verify: None,
                releases: &releases,
            },
        );
        let preamble = reuse_preamble(&decided.trees, &commands);
        let budget = Self::check_timeout(&testing, (!final_verification).then_some(level));
        let timeout = match timeout_secs {
            Some(0) => return Err(reject("the time limit must be at least 1 second".into())),
            Some(secs) => budget.min(Duration::from_secs(secs)),
            None => budget,
        };
        let id = self.fresh_id("check");
        let (commit, repo_commits) = commits_at(&root, &repos);
        let bases = self.check_bases(&run, &root, &repos);
        let seqs = self.start_check(NewCheck {
            id: id.clone(),
            run_id: run_id.clone(),
            purpose: CheckPurpose::Attempt,
            stage_id: Some(stage.id.clone()),
            attempt_id: Some(attempt.id.clone()),
            agent: Some(agent_id.0.clone()),
            level: (!final_verification).then_some(level),
            mode: final_verification.then_some(testing.final_verification_mode.value),
            commands,
            skipped,
            commit,
            repo_commits,
            trees: decided.trees,
            full_requested: false,
            timeout,
            started_by: agent_id.0.clone(),
            done: Vec::new(),
            preamble,
            failed: None,
            cleanup: Vec::new(),
            place,
            root,
            repos,
            bases,
            evidence: decided.evidence,
            recheck: dirs,
        })?;
        // A worker that runs checks is working.
        let mut seqs = seqs;
        seqs.extend(self.note_worker_progress(&agent_id.0)?);
        Ok((id, false, seqs))
    }

    /// The intake check of a cloud attempt whose result was merged into
    /// `plans` (ADR-009 section 2): the workspace's test commands at the
    /// stage's testing level, in the plan checkout, started by the daemon
    /// as a check of the attempt (same slot, memory cap and log as a
    /// worker's `sambl check run`). Commands with placeholders only a
    /// worker fills in are skipped; none left starts nothing. A multi-repo
    /// attempt's (amendment A6) is one check over its repos' plan
    /// checkouts, rooted where the plan's checkouts are, as for a local
    /// multi-repo attempt.
    pub(crate) fn start_cloud_intake_check(
        &mut self,
        attempt: &StageAttempt,
        plans: &[PlanRepoBranch],
    ) -> Result<IntakeCheck, DaemonError> {
        let run = self
            .run_by_id(&attempt.run_id)
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", attempt.run_id.0)))?;
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        let testing = self.effective_testing_of(&run)?;
        let level = attempt
            .test_level
            .as_ref()
            .map(|level| level.level)
            .unwrap_or_else(|| AttemptTestLevel::of(&stage, &testing).level);
        // One repo of a multi-repo workspace is rooted at the plan root too,
        // with the repo a folder below it, as a worker's checkout: a check
        // host mirrors it at that folder and runs its commands there, not
        // in the remote checkout's root.
        let (root, repos): (PathBuf, Vec<(String, PathBuf)>) = match plans {
            [plan] if plan.repo.is_empty() => (PathBuf::from(&plan.worktree), Vec::new()),
            _ => (
                self.plan_worktree_path(&attempt.run_id),
                plans
                    .iter()
                    .map(|plan| (plan.repo.clone(), PathBuf::from(&plan.worktree)))
                    .collect(),
            ),
        };
        let stage_repos = (run.workspace_repos.is_some() && !stage.repos.is_empty())
            .then_some(stage.repos.as_slice());
        let entries = self.test_command_sets(&run, stage_repos)?;
        let planned =
            Self::place_commands(&entries, |commands| commands.runs_at(level), &root, &repos);
        if planned.commands.is_empty() {
            return Ok(IntakeCheck {
                check_id: None,
                level,
                skipped: planned.skipped,
                seqs: Vec::new(),
            });
        }
        let id = self.fresh_id("check");
        let (commit, repo_commits) = commits_at(&root, &repos);
        let bases = self.check_bases(&run, &root, &repos);
        let seqs = self.start_check(NewCheck {
            id: id.clone(),
            run_id: attempt.run_id.clone(),
            purpose: CheckPurpose::Attempt,
            stage_id: Some(stage.id.clone()),
            attempt_id: Some(attempt.id.clone()),
            agent: None,
            level: Some(level),
            mode: None,
            commands: planned.commands,
            skipped: planned.skipped.clone(),
            commit,
            repo_commits,
            trees: Vec::new(),
            full_requested: false,
            timeout: Self::check_timeout(&testing, Some(level)),
            started_by: "daemon".into(),
            done: Vec::new(),
            preamble: String::new(),
            failed: None,
            cleanup: Vec::new(),
            place: CheckWhere::Auto,
            root,
            repos,
            bases,
            evidence: HashMap::new(),
            recheck: Vec::new(),
        })?;
        Ok(IntakeCheck {
            check_id: Some(id),
            level,
            skipped: planned.skipped,
            seqs,
        })
    }

    /// The check `CheckStatus` names: by id, else the newest of the attempt,
    /// else of the plan.
    fn find_check(
        &self,
        check_id: Option<&str>,
        attempt_id: Option<&str>,
        run_id: Option<&RunId>,
    ) -> Result<Check, DaemonError> {
        let reject = DaemonError::Rejected;
        if let Some(id) = check_id {
            return self
                .journal
                .check(id)?
                .ok_or_else(|| reject(format!("unknown check {id}")));
        }
        if attempt_id.is_none() && run_id.is_none() {
            return Err(reject("name a check, an attempt or a plan".into()));
        }
        // Indexed: this runs under the daemon lock, for every worker's
        // `sambl check status`.
        self.journal
            .latest_check(attempt_id, run_id.map(|run| run.0.as_str()))?
            .ok_or_else(|| reject("no check yet".into()))
    }

    /// `CheckStatus`: `{ check, progress }`; progress is `null` once it
    /// finished.
    pub(crate) fn check_status(
        &self,
        check_id: Option<&str>,
        attempt_id: Option<&str>,
        run_id: Option<&RunId>,
    ) -> Result<serde_json::Value, DaemonError> {
        let check = self.find_check(check_id, attempt_id, run_id)?;
        let progress = self.checks.live.get(&check.id).map(|live| {
            let step = live.progress.step.load(Ordering::SeqCst);
            let step_started = live.progress.step_started.load(Ordering::SeqCst);
            let now = Self::now_millis();
            let log_bytes = std::fs::metadata(&check.log_path)
                .map(|meta| meta.len())
                .unwrap_or(0);
            serde_json::json!({
                "step": step,
                "steps": check.commands.len(),
                "command": check.commands.get(step).map(|step| step.command.clone()),
                "elapsed_ms": now.saturating_sub(ms(&check.started_at)),
                "step_elapsed_ms": if step_started == 0 { 0 } else { now.saturating_sub(step_started) },
                "log_bytes": log_bytes,
                "last_line": setup::tail_chars(Path::new(&check.log_path), 300)
                    .lines()
                    .last()
                    .unwrap_or_default()
                    .to_string(),
            })
        });
        Ok(serde_json::json!({
            "check": check,
            "progress": progress,
            "summary": summary_line(&check),
        }))
    }

    /// `CheckLog`: the log from byte `after`, else its last `max_bytes`.
    pub(crate) fn check_log(
        &self,
        check_id: &str,
        after: Option<u64>,
        max_bytes: Option<u64>,
    ) -> Result<serde_json::Value, DaemonError> {
        use std::io::{Read, Seek, SeekFrom};
        let check = self
            .journal
            .check(check_id)?
            .ok_or_else(|| DaemonError::Rejected(format!("unknown check {check_id}")))?;
        let max = max_bytes.unwrap_or(LOG_READ_DEFAULT).clamp(1, LOG_READ_MAX);
        let running = check.status == CheckState::Running;
        let Ok(mut file) = std::fs::File::open(&check.log_path) else {
            return Ok(serde_json::json!({
                "check_id": check.id, "text": "", "start": 0, "end": 0, "size": 0,
                "running": running, "missing": true,
            }));
        };
        let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        let start = match after {
            Some(after) => after.min(size),
            None => size.saturating_sub(max),
        };
        let _ = file.seek(SeekFrom::Start(start));
        let mut bytes = Vec::new();
        let _ = file.take(max).read_to_end(&mut bytes);
        let mut skip = 0;
        if after.is_none() {
            // Start at a whole character when reading from the end.
            while skip < bytes.len() && bytes[skip] & 0xC0 == 0x80 {
                skip += 1;
            }
        }
        let keep = skip + whole_chars(&bytes[skip..]);
        let text = String::from_utf8_lossy(&bytes[skip..keep]).into_owned();
        Ok(serde_json::json!({
            "check_id": check.id,
            "text": text,
            "start": start + skip as u64,
            "end": start + keep as u64,
            "size": size,
            "running": running,
        }))
    }

    /// `CheckCancel`: stop a running check.
    pub(crate) fn cancel_check(
        &mut self,
        check_id: &str,
        by: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let check = self
            .journal
            .check(check_id)?
            .ok_or_else(|| DaemonError::Rejected(format!("unknown check {check_id}")))?;
        if check.status != CheckState::Running {
            return Err(DaemonError::Rejected(format!(
                "{check_id} is not running ({})",
                check.status.as_str()
            )));
        }
        let by = by
            .map(|by| by.trim().to_string())
            .filter(|by| !by.is_empty())
            .unwrap_or_else(|| "user".into());
        match self.checks.live.get_mut(check_id) {
            Some(live) => {
                live.cancelled_by = Some(by);
                live.stop.store(true, Ordering::SeqCst);
                // One waiting for a slot ends now; a running one when its
                // thread has stopped its commands.
                if self.checks.is_waiting(check_id) {
                    return self.apply_check_results();
                }
                Ok(Vec::new())
            }
            // Journaled as running with no thread: finish it now.
            None => {
                let finish = CheckFinish {
                    check_id: check.id.clone(),
                    status: CheckState::Cancelled,
                    finished_at: Self::now_millis().to_string(),
                    duration_ms: Self::now_millis().saturating_sub(ms(&check.started_at)),
                    failing_command: None,
                    last_lines: Some(format!("# cancelled by {by}")),
                    log_path: check.log_path.clone(),
                    memory_limit_hit: None,
                    checkout_changes: None,
                    not_reusable: None,
                    results: Vec::new(),
                    remote: None,
                };
                let mut seqs = vec![self.journal.append(&Event::CheckFinished {
                    finish: finish.clone(),
                })?];
                let mut done = check;
                done.finish(&finish);
                seqs.extend(self.after_check(&done)?);
                Ok(seqs)
            }
        }
    }

    // ------------------------------------------------------------------
    // The Verify plan stage
    // ------------------------------------------------------------------

    /// Whether `stage` is the daemon's Verify plan stage.
    pub(crate) fn is_auto_verify(stage: &Stage) -> bool {
        stage.auto_added && stage.kind == StageKind::Verify
    }

    /// The Verify plan stage's spec.
    fn verify_stage_spec(testing: &EffectiveTesting) -> String {
        format!(
            "Sambl runs this stage itself, with no agent: it merges the base branch into the plan branch in the plan worktree, then runs the workspace's test commands for the plan's final verification ({}) one after another, each in a memory-capped job, within {} minutes (the final verification budget times the over-budget multiple). When it runs again after a pass, a repo whose tree is the one that pass tested keeps it: its commands are not run again (incremental; `sambl plan testing --run <id> --final-verification-scope full` turns that off, `sambl check rerun --check <id> --full` runs one verification in full). When every check passes, the stage is done. When the merge conflicts or a check fails, Sambl starts an agent with the failing check and its log. Only the user skips it: `sambl plan remove --run <id> --stage <this stage> --reason '<why>'` records the skip on the plan and its landing, and it is not added again; removed without a recorded skip, it is added again and Land waits for it.",
            testing.final_verification_mode.value.as_str(),
            u64::from(testing.budgets.final_verification.value)
                * u64::from(testing.over_budget_multiple.value),
        )
    }

    /// The testing of `run` when Sambl's Verify plan stage is due: its final
    /// verification runs before landing, its workspace has test commands
    /// for it in the plan's repos, it has none, no removal of one recorded
    /// the user's skip (`StageRemoved::verify_skip`; a Verify removed
    /// without one is added again), and it has unfinished stages, or
    /// (`finished_too`, at Land) all its stages are done but its branches
    /// never landed.
    pub(crate) fn verify_stage_due(
        &self,
        run: &Run,
        finished_too: bool,
    ) -> Result<Option<EffectiveTesting>, DaemonError> {
        if run.is_session() || run.archived || run.pipeline.stages.is_empty() {
            return Ok(None);
        }
        let stages = self.journal.stages_of_run(&run.id)?;
        let pipeline: Vec<&Stage> = run
            .pipeline
            .stages
            .iter()
            .filter_map(|id| stages.iter().find(|stage| stage.id == *id))
            .collect();
        if pipeline.iter().any(|stage| Self::is_auto_verify(stage)) {
            return Ok(None);
        }
        let unfinished = pipeline
            .iter()
            .any(|stage| !matches!(stage.status, StageStatus::Done | StageStatus::Skipped));
        let unlanded =
            !run.branches.is_empty() && run.branches.iter().all(|branch| branch.landed.is_none());
        if !(unfinished || finished_too && unlanded) {
            return Ok(None);
        }
        let testing = self.effective_testing_of(run)?;
        if testing.final_verification_mode.value == FinalVerificationMode::None
            || testing.final_verification_when.value != FinalVerificationWhen::BeforeLanding
        {
            return Ok(None);
        }
        // The plan's repos, as its checks will run them: test commands
        // scoped to a repo need its checkout. Before a multi-repo plan has
        // a branch only unscoped commands count; the next dispatch looks
        // again.
        let (root, repos) = self.verify_places(run);
        let planned = self.final_commands(run, &testing, &root, &repos)?;
        if planned.commands.is_empty() || self.journal.verify_skip_recorded(&run.id)?.is_some() {
            return Ok(None);
        }
        Ok(Some(testing))
    }

    /// The hint an agent or role gets when it adds a Verify stage of its
    /// own (`plan add --kind verify`, or a plan edit to that kind) on a plan
    /// whose Verify plan stage exists or is due: the add goes through, but
    /// only Sambl's own stage counts for Land. `None` for the user's adds
    /// (`by` unset) and for plans with no Verify plan stage to come.
    pub(crate) fn hand_made_verify_hint(
        &self,
        run_id: &RunId,
        stage_id: &StageId,
        by: Option<&AgentId>,
    ) -> Option<&'static str> {
        by?;
        let stage = self.journal.stage(run_id, stage_id).ok()??;
        if stage.kind != StageKind::Verify || Self::is_auto_verify(&stage) {
            return None;
        }
        let run = self.journal.run(run_id).ok()??;
        let exists = self
            .journal
            .stages_of_run(run_id)
            .ok()?
            .iter()
            .any(|other| run.pipeline.stages.contains(&other.id) && Self::is_auto_verify(other));
        (exists || self.verify_stage_due(&run, true).ok()?.is_some()).then_some(
            "This stage will not count for Land: only Sambl's own Verify plan stage does. To check something extra before landing, use `sambl check run --final --commands '...'`, or let the auto Verify run.",
        )
    }

    /// Add the Verify plan stage at the end of `run` when it is due
    /// ([`Self::verify_stage_due`]).
    pub(crate) fn ensure_verify_stage(
        &mut self,
        run: &Run,
        finished_too: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(testing) = self.verify_stage_due(run, finished_too)? else {
            return Ok(Vec::new());
        };
        let stage = Stage {
            id: StageId(self.fresh_id("stage")),
            kind: StageKind::Verify,
            title: VERIFY_STAGE_TITLE.into(),
            spec: Self::verify_stage_spec(&testing),
            status: StageStatus::Queued,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
            owner: None,
            gate: false,
            accepted: true,
            auto_accepted: false,
            proposed_by: ProposedBy::Human,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: String::new(),
            test_level_set_by: None,
            risk_accepted: None,
            auto_added: true,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        };
        tracing::info!(run = %run.id.0, stage = %stage.id.0, "verify plan stage added");
        Ok(vec![self.journal.append(&Event::StageAdded {
            run_id: run.id.clone(),
            stage,
            after: None,
        })?])
    }

    /// Why landing `run` waits on its stages, plan-wide: Sambl's Verify plan
    /// stage (by kind and `auto_added`, never by title) that has not passed
    /// while the final verification runs before landing, and each failed
    /// stage. `running_check` = its Verify checks run now, which say so
    /// themselves. Returns (the Verify reason, the failed stages' reasons).
    pub(crate) fn landing_stage_gates(
        &self,
        run: &Run,
        stages: &[Stage],
        running_check: bool,
    ) -> Result<(Option<String>, Vec<String>), DaemonError> {
        if run.is_session() {
            return Ok((None, Vec::new()));
        }
        let pipeline: Vec<&Stage> = run
            .pipeline
            .stages
            .iter()
            .filter_map(|id| stages.iter().find(|stage| stage.id == *id))
            .collect();
        let mut verify = None;
        if self.verify_stage_due(run, true)?.is_some() {
            verify = Some(format!(
                "plan {}: Sambl's Verify plan has not run (the final verification runs before landing); Land adds its stage and starts it. Land once it passes, or (the user only) land past it with `sambl plan land --run {} --skip-verify --reason '<why>'`{}",
                run.id.0, run.id.0, Self::only_own_verify_counts(&pipeline)
            ));
        } else if let Some(stage) = pipeline.iter().find(|stage| Self::is_auto_verify(stage)) {
            let testing = self.effective_testing_of(run)?;
            let before_landing = testing.final_verification_mode.value
                != FinalVerificationMode::None
                && testing.final_verification_when.value == FinalVerificationWhen::BeforeLanding;
            if before_landing && stage.status != StageStatus::Done && !running_check {
                let last = self
                    .journal
                    .checks_of_run(&run.id)?
                    .into_iter()
                    .rev()
                    .find(|check| {
                        check.purpose == CheckPurpose::FinalVerification
                            && check.stage_id.as_ref() == Some(&stage.id)
                    });
                let state = match stage.status {
                    StageStatus::Queued => "queued, not run yet".to_string(),
                    StageStatus::Running => "running (its agent works on a failure)".to_string(),
                    other => format!("{other:?}").to_lowercase(),
                };
                let check = last
                    .map(|check| match check.status {
                        // Queued again: the plan branch moved past it.
                        CheckState::Pass => {
                            format!("; the plan branch moved on since its pass ({})", check.id)
                        }
                        status => format!("; its latest check, {}, {}", check.id, status.as_str()),
                    })
                    .unwrap_or_default();
                verify = Some(format!(
                    "plan {}: Sambl's Verify plan stage ({}) has not passed: it is {state}{check}. Land once it passes, or (the user only) land past it with `sambl plan land --run {} --skip-verify --reason '<why>'`{}",
                    run.id.0, stage.id.0, run.id.0, Self::only_own_verify_counts(&pipeline)
                ));
            }
        }
        let failed = pipeline
            .iter()
            .filter(|stage| stage.status == StageStatus::Failed && !Self::is_auto_verify(stage))
            .map(|stage| {
                format!(
                    "plan {}: stage {} \"{}\" failed; retry, finish or remove it, or land past it with `sambl plan land --run {} --allow-failed --reason '<why>'`",
                    run.id.0, stage.id.0, stage.title, run.id.0
                )
            })
            .collect();
        Ok((verify, failed))
    }

    /// What the Verify refusal adds when `pipeline` has a verify stage added
    /// by hand: it is an agent's stage like any other, and only Sambl's own
    /// Verify plan stage (kind and `auto_added`) is the landing gate.
    fn only_own_verify_counts(pipeline: &[&Stage]) -> String {
        let by_hand: Vec<&str> = pipeline
            .iter()
            .filter(|stage| stage.kind == StageKind::Verify && !stage.auto_added)
            .map(|stage| stage.id.0.as_str())
            .collect();
        if by_hand.is_empty() {
            return String::new();
        }
        format!(
            ". Only Sambl's own Verify plan stage counts here: a verify stage added by hand ({}) is an agent's stage like any other",
            by_hand.join(", ")
        )
    }

    /// Where `PlanAddStage` puts a stage given no position: before a Verify
    /// plan stage that has not started and is last, so it stays last.
    pub(crate) fn before_verify_stage(
        &self,
        run_id: &RunId,
    ) -> Result<Option<StageId>, DaemonError> {
        let Some(run) = self.journal.run(run_id)? else {
            return Ok(None);
        };
        let [.., before, last] = run.pipeline.stages.as_slice() else {
            return Ok(None);
        };
        let Some(stage) = self.journal.stage(run_id, last)? else {
            return Ok(None);
        };
        Ok(
            (Self::is_auto_verify(&stage) && stage.status == StageStatus::Queued)
                .then(|| before.clone()),
        )
    }

    /// Dispatch of the Verify plan stage. `None` = the normal path starts
    /// its agent (an attempt is under way); otherwise the checks run.
    pub(crate) fn dispatch_verify_stage(
        &mut self,
        run_id: &RunId,
        stage: &Stage,
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        if self.active_attempt(run_id, &stage.id)?.is_some() {
            return Ok(None);
        }
        let running = self
            .journal
            .checks_of_run(run_id)?
            .into_iter()
            .any(|check| {
                check.status == CheckState::Running
                    && check.purpose == CheckPurpose::FinalVerification
                    && check.stage_id.as_ref() == Some(&stage.id)
            });
        if running {
            return Ok(Some(Vec::new()));
        }
        // A workspace with --verify-in-cloud: merged here, then the normal
        // path holds it as a cloud stage (`cloud_verify`).
        let (mut seqs, cloud) = self.begin_cloud_verification(run_id, stage)?;
        if !cloud {
            seqs.extend(self.begin_verification(run_id, stage)?);
        }
        Ok(Some(seqs))
    }

    /// Merge the base into the plan branch, then start the final checks.
    fn begin_verification(
        &mut self,
        run_id: &RunId,
        stage: &Stage,
    ) -> Result<Vec<u64>, DaemonError> {
        let run = self
            .run_by_id(run_id)
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))?;
        let testing = self.effective_testing_of(&run)?;
        let mode = testing.final_verification_mode.value;
        let skip = if mode == FinalVerificationMode::None {
            Some("this plan's final verification is none".to_string())
        } else if testing.final_verification_when.value == FinalVerificationWhen::AfterLanding {
            Some("this plan verifies after landing; the checks run once it is landed".to_string())
        } else {
            None
        };
        if let Some(reason) = skip {
            return self.skip_verify_stage(run_id, stage, &reason);
        }
        let mut seqs = vec![self.journal.append(&Event::StageUpdated {
            run_id: run_id.clone(),
            stage_id: stage.id.clone(),
            status: StageStatus::Running,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        })?];
        let (root, repos) = self.verify_places(&run);
        let multi = !repos.is_empty();
        let VerifyMerges {
            mut steps,
            done,
            mut preamble,
            failed,
            merged_from,
        } = Self::verification_merges(&run);
        let planned = self.final_commands(&run, &testing, &root, &repos)?;
        if planned.commands.is_empty() && failed.is_none() {
            seqs.extend(self.skip_verify_stage(
                run_id,
                stage,
                "this workspace has no test commands for the final verification any more",
            )?);
            return Ok(seqs);
        }
        let mut commands = self.setup_steps(&run, &root, &repos);
        commands.extend(planned.commands);
        // Incremental: commands an earlier pass at these trees stands for
        // are not run.
        let mut trees = Vec::new();
        let mut evidence = HashMap::new();
        let mut recheck = Vec::new();
        let mut full_requested = false;
        if failed.is_none() {
            full_requested = self.checks.full_requested.remove(run_id)
                || self.full_run_pending(run_id, &stage.id)?;
            let full = if testing.final_verification_scope.value == FinalVerificationScope::Full {
                Some(format!(
                    "incremental verification is off (final_verification_scope full, {})",
                    testing.final_verification_scope.source.as_str()
                ))
            } else if full_requested {
                Some("the user asked for one".to_string())
            } else {
                None
            };
            let mut now: Vec<verify_reuse::RepoNow> = run
                .branches
                .iter()
                .map(|plan| {
                    let tree = worktrees::tree_of(Path::new(&plan.worktree), "HEAD").ok();
                    let merged = merged_from
                        .get(&plan.repo)
                        .is_some_and(|before| before.is_none() || *before != tree)
                        .then(|| plan.base_branch.clone());
                    verify_reuse::RepoNow {
                        repo: plan.repo.clone(),
                        tree,
                        merged,
                        entries: None,
                    }
                })
                .collect();
            let mut listed: Vec<(String, PathBuf)> = run
                .branches
                .iter()
                .map(|plan| (plan.repo.clone(), PathBuf::from(&plan.worktree)))
                .collect();
            // The other repos of a multi-repo root are the user's checkouts,
            // linked into the plan root: a command at the root reads them
            // as they are, uncommitted changes included. Hashed only when
            // such a command could be reused (Git under the lock).
            if multi {
                let others: Vec<(String, PathBuf)> = run
                    .workspace_repos
                    .iter()
                    .flatten()
                    .filter(|repo| !now.iter().any(|known| known.repo == **repo))
                    .map(|repo| (repo.clone(), multirepo::join_rel(&root, repo)))
                    .collect();
                let at_root = commands
                    .iter()
                    .any(|step| step.kind == CheckStepKind::Test && step.repo.is_empty());
                if full.is_none() && at_root {
                    now.extend(work_trees(
                        &others,
                        &format!("verify-{}", run_id.0),
                        &self.check_tree_scratch(),
                    ));
                    listed.extend(others.iter().cloned());
                    recheck = others;
                } else {
                    now.extend(others.into_iter().map(|(repo, _)| verify_reuse::RepoNow {
                        repo,
                        tree: None,
                        merged: None,
                        entries: None,
                    }));
                }
            }
            now.sort_by(|a, b| a.repo.cmp(&b.repo));
            // Commands that declare inputs key on their ids, even in a full
            // run (so its passes count later). Git under the lock, as the
            // trees above.
            if check_inputs::wanted(&commands) {
                check_inputs::list_repos(&mut now, &listed);
            }
            check_inputs::fill_inputs(&mut commands, &now);
            let previous = self.last_verify_pass(run_id)?;
            self.load_pass_index()?;
            let workspace = workspace_key(&run.root, &run.id);
            let releases = self.release_evidence(&workspace)?;
            let decided = verify_reuse::decide(
                &mut commands,
                &now,
                &verify_reuse::Reuse {
                    index: &self.checks.passes,
                    workspace: &workspace,
                    level: TestLevel::Full,
                    now: Self::now_millis(),
                    full: full.as_deref(),
                    verify: Some(previous.as_ref()),
                    releases: &releases,
                },
            );
            trees = decided.trees;
            evidence = decided.evidence;
            if !trees.is_empty() {
                preamble
                    .push_str("\n# which repos' commands run (incremental final verification):\n");
                for tree in &trees {
                    let name = if tree.repo.is_empty() {
                        "the plan"
                    } else {
                        &tree.repo
                    };
                    let kept_by_inputs = commands.iter().any(|step| {
                        step.unchanged_since.is_some()
                            && check_inputs::by_inputs(step)
                            && (step.repo == tree.repo || step.repo.is_empty())
                    });
                    let what = if tree.unchanged_since.is_some() {
                        "its commands that passed then are not run"
                    } else if kept_by_inputs {
                        "its other commands run"
                    } else {
                        "its commands run"
                    };
                    preamble.push_str(&format!("#   {name}: {}; {what}\n", tree.reason));
                }
                preamble.push_str(&inputs_unread(&commands));
            }
        }
        steps.extend(commands);
        // What it verifies: the plan tips after the merge. A later commit
        // on a plan branch makes it stale (`requeue_stale_verification`).
        let (commit, repo_commits) = commits_at(&root, &repos);
        let bases = self.check_bases(&run, &root, &repos);
        let id = self.fresh_id("check");
        seqs.extend(self.start_check(NewCheck {
            id,
            run_id: run_id.clone(),
            purpose: CheckPurpose::FinalVerification,
            stage_id: Some(stage.id.clone()),
            attempt_id: None,
            agent: None,
            level: None,
            mode: Some(mode),
            commands: steps,
            skipped: planned.skipped,
            commit,
            repo_commits,
            trees,
            full_requested,
            timeout: Self::check_timeout(&testing, None),
            started_by: "daemon".into(),
            done,
            preamble,
            failed,
            cleanup: Vec::new(),
            place: CheckWhere::Auto,
            root,
            repos,
            bases,
            evidence,
            recheck,
        })?);
        Ok(seqs)
    }

    /// Where Verify plan's checks run: the plan worktree(s), else the plan
    /// root; and the plan repos (rel, worktree; empty for a single repo).
    pub(crate) fn verify_places(&self, run: &Run) -> (PathBuf, Vec<(String, PathBuf)>) {
        let multi = run.branches.iter().any(|plan| !plan.repo.is_empty());
        let root = if run.branches.is_empty() {
            PathBuf::from(&run.root)
        } else if multi {
            self.plan_worktree_path(&run.id)
        } else {
            PathBuf::from(&run.branches[0].worktree)
        };
        let repos: Vec<(String, PathBuf)> = run
            .branches
            .iter()
            .filter(|plan| !plan.repo.is_empty())
            .map(|plan| (plan.repo.clone(), PathBuf::from(&plan.worktree)))
            .collect();
        (root, repos)
    }

    /// Merge the base branch into each plan branch of `run` in its plan
    /// worktree, as Verify plan does before its checks (Git under the
    /// lock); a failed merge stops at that repo.
    pub(crate) fn verification_merges(run: &Run) -> VerifyMerges {
        let mut steps = Vec::new();
        let mut done = Vec::new();
        let mut preamble = String::new();
        let mut failed: Option<String> = None;
        // Each plan repo's tree before the merge, when the merge ran.
        let mut merged_from: HashMap<String, Option<String>> = HashMap::new();
        for plan in &run.branches {
            let started = Instant::now();
            let (base, plan_branch) = (&plan.base_branch, &plan.plan_branch);
            let worktree = PathBuf::from(&plan.worktree);
            let mut step = CheckCommand {
                repo: plan.repo.clone(),
                command: format!("git merge --no-ff {base}"),
                dir: plan.worktree.clone(),
                kind: CheckStepKind::Merge,
                remote: false,
                unchanged_since: None,
                knowledge: None,
                limits: CommandLimits::default(),
                inputs: Vec::new(),
                light: false,
            };
            let merged: Result<String, String> = (|| {
                let repo = Self::repo_dir(run, &plan.repo)
                    .ok_or_else(|| format!("the checkout of {} is gone", plan.repo))?;
                if !worktree.exists() {
                    Self::attach_plan_worktree(&repo, plan)?;
                }
                if let Some(reason) = Self::plan_worktree_blocking(&worktree, plan_branch) {
                    return Err(reason);
                }
                let base_sha = worktrees::rev_parse(&repo, &format!("refs/heads/{base}"))?;
                step.command = format!("git merge --no-ff {base_sha}  # {base} into {plan_branch}");
                if worktrees::is_merged_into(&repo, &base_sha, plan_branch) {
                    return Ok(format!("{base} at {base_sha} is already in {plan_branch}"));
                }
                merged_from.insert(
                    plan.repo.clone(),
                    worktrees::tree_of(&worktree, "HEAD").ok(),
                );
                match worktrees::merge_rev_into(
                    &worktree,
                    &base_sha,
                    &format!("sambl: bring {base} into {plan_branch} for final verification"),
                ) {
                    Ok(()) => Ok(format!("merged {base} at {base_sha} into {plan_branch}")),
                    Err(worktrees::MergeRefusal::Conflict(files)) => Err(format!(
                        "merging {base} at {base_sha} into {plan_branch} conflicts; the merge was aborted. Conflicting files:\n{}",
                        files
                            .iter()
                            .map(|file| format!("  {file}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    )),
                    Err(worktrees::MergeRefusal::Failed(error)) => Err(error),
                }
            })();
            let (status, detail) = match merged {
                Ok(detail) => (CheckState::Pass, detail),
                Err(error) => (CheckState::Fail, error),
            };
            preamble.push_str(&format!(
                "\n$ {}\n# in {}\n{detail}\n",
                step.command, step.dir
            ));
            done.push(CheckStepResult {
                index: steps.len() as u32,
                status,
                duration_ms: started.elapsed().as_millis() as u64,
                detail: Some(detail.lines().next().unwrap_or_default().to_string()),
                host: None,
                peak_commit: None,
            });
            steps.push(step);
            if status != CheckState::Pass {
                failed = Some(detail);
                break;
            }
        }
        VerifyMerges {
            steps,
            done,
            preamble,
            failed,
            merged_from,
        }
    }

    /// Skip the Verify plan stage, and say why.
    pub(crate) fn skip_verify_stage(
        &mut self,
        run_id: &RunId,
        stage: &Stage,
        reason: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = vec![self.journal.append(&Event::StageUpdated {
            run_id: run_id.clone(),
            stage_id: stage.id.clone(),
            status: StageStatus::Skipped,
            progress: stage.progress,
            done_items: stage.done_items,
            total_items: stage.total_items,
        })?];
        seqs.extend(self.check_message(
            run_id,
            "orchestrator".into(),
            "verify_skipped",
            format!("{} skipped", stage.title),
            format!("{} was skipped: {reason}.", stage.title),
            Some(stage.id.clone()),
            None,
        )?);
        seqs.extend(self.reconcile_runnable_stage(run_id)?);
        Ok(seqs)
    }

    /// A final verification check ended: pass = the stage is done; a
    /// failure starts the stage's agent; a cancel fails the stage.
    fn verify_check_finished(&mut self, check: &Check) -> Result<Vec<u64>, DaemonError> {
        let Some(stage_id) = &check.stage_id else {
            return Ok(Vec::new());
        };
        let run_id = &check.run_id;
        let Ok(stage) = self.stage_for_run(run_id, stage_id) else {
            return Ok(Vec::new());
        };
        if stage.status != StageStatus::Running || self.active_attempt(run_id, stage_id)?.is_some()
        {
            return Ok(Vec::new());
        }
        let mut seqs = Vec::new();
        match check.status {
            CheckState::Pass => {
                seqs.push(self.journal.append(&Event::StageUpdated {
                    run_id: run_id.clone(),
                    stage_id: stage_id.clone(),
                    status: StageStatus::Done,
                    progress: 1.0,
                    done_items: stage.total_items,
                    total_items: stage.total_items,
                })?);
                let unchanged = check.unchanged_commands();
                let tests = check
                    .commands
                    .iter()
                    .filter(|step| step.kind == CheckStepKind::Test)
                    .count()
                    - unchanged;
                let kept = if unchanged == 0 {
                    String::new()
                } else {
                    format!(
                        "; {unchanged} more not run, their repos unchanged since a passing verification (Repos below; `sambl check rerun --check {} --full` runs every command)",
                        check.id
                    )
                };
                let body = match crate::cloud_verify::cloud_session_of(check) {
                    Some(attempt) => format!(
                        "The final verification ran as cloud session {attempt} (this workspace verifies in the cloud: the session's reported checks are the gate; {}). The plan can be landed.\n{}",
                        if tests == 0 {
                            "nothing was deferred to this PC or the check host".to_string()
                        } else {
                            format!(
                                "{tests} deferred commands passed here in {}",
                                human_ms(check.duration_ms.unwrap_or(0))
                            )
                        },
                        report(check)
                    ),
                    None => format!(
                        "Sambl ran the final verification itself ({}): {tests} commands passed in {} with no agent{kept}. The plan can be landed.\n{}",
                        check.id,
                        human_ms(check.duration_ms.unwrap_or(0)),
                        report(check)
                    ),
                };
                seqs.extend(self.check_message(
                    run_id,
                    "orchestrator".into(),
                    "verify_passed",
                    format!("{} passed", stage.title),
                    body,
                    Some(stage_id.clone()),
                    None,
                )?);
                seqs.extend(self.reconcile_runnable_stage(run_id)?);
                seqs.extend(self.reconcile_dependents(run_id)?);
                seqs.extend(self.child_plan_finished_notice(run_id)?);
                // The last step of verifying before landing: review the
                // workspace knowledge against the plan tip.
                seqs.extend(self.knowledge_after_final_verification(run_id));
            }
            CheckState::Fail | CheckState::Timeout => {
                seqs.extend(self.check_message(
                    run_id,
                    "orchestrator".into(),
                    "verify_failed",
                    format!("{} failed", stage.title),
                    format!(
                        "The final verification did not pass; Sambl starts an agent for it with this in its brief.\n{}",
                        report(check)
                    ),
                    Some(stage_id.clone()),
                    None,
                )?);
                // The normal path: an attempt, a checkout, the agent. A
                // paused plan runs the checks again once resumed.
                if self.run_paused(run_id)? {
                    seqs.push(self.journal.append(&Event::StageUpdated {
                        run_id: run_id.clone(),
                        stage_id: stage_id.clone(),
                        status: StageStatus::Queued,
                        progress: stage.progress,
                        done_items: stage.done_items,
                        total_items: stage.total_items,
                    })?);
                } else {
                    seqs.extend(self.dispatch_discovered_stage(run_id, &stage)?);
                }
            }
            CheckState::Cancelled => {
                seqs.push(self.journal.append(&Event::StageUpdated {
                    run_id: run_id.clone(),
                    stage_id: stage_id.clone(),
                    status: StageStatus::Failed,
                    progress: stage.progress,
                    done_items: stage.done_items,
                    total_items: stage.total_items,
                })?);
                seqs.extend(self.check_message(
                    run_id,
                    "orchestrator".into(),
                    "verify_cancelled",
                    format!("{} cancelled", stage.title),
                    format!(
                        "The final verification checks were cancelled ({}). Retry the stage to run them again.",
                        summary_line(check)
                    ),
                    Some(stage_id.clone()),
                    None,
                )?);
            }
            CheckState::Running | CheckState::Interrupted => {}
        }
        Ok(seqs)
    }

    /// The part of a Verify plan agent's brief that says what failed and
    /// what to do; empty for other stages.
    pub(crate) fn verify_failure_brief(
        &self,
        attempt: &StageAttempt,
        stage: &Stage,
    ) -> Result<String, DaemonError> {
        if !Self::is_auto_verify(stage) {
            return Ok(String::new());
        }
        let Some(check) = self
            .journal
            .checks_of_run(&attempt.run_id)?
            .into_iter()
            .rev()
            .find(|check| {
                check.purpose == CheckPurpose::FinalVerification
                    && check.stage_id.as_ref() == Some(&stage.id)
                    && check.status.finished()
            })
        else {
            return Ok(String::new());
        };
        let run = self.run_by_id(&attempt.run_id);
        let run_id = &attempt.run_id.0;
        let forked = run
            .as_ref()
            .and_then(|run| run.branches.first())
            .map(|plan| plan.forked_from.clone())
            .unwrap_or_else(|| "<the plan's fork point>".into());
        let merge_failed = check.commands.iter().enumerate().any(|(index, step)| {
            step.kind == CheckStepKind::Merge
                && check.results.iter().any(|result| {
                    result.index as usize == index && result.status != CheckState::Pass
                })
        });
        let mut out = vec![format!(
            "FINAL VERIFICATION FAILED. Sambl ran this plan's final verification itself and it did not pass (this section wins over the testing section below):\n{}",
            report(&check)
        )];
        if merge_failed {
            out.push("The base branch could not be merged into the plan branch (see the merge step above). In your checkout, merge the base at the SHA shown (`git merge <sha>`), resolve the conflicting files keeping both sides' intent, run the tests the merge touches, and commit the merge.".into());
        }
        // The stages and the level each ran at, to find the culprit.
        let attempts = self.journal.attempts_of_run(&attempt.run_id)?;
        let stages: Vec<String> = run
            .as_ref()
            .map(|run| {
                run.pipeline
                    .stages
                    .iter()
                    .filter(|id| **id != stage.id)
                    .filter_map(|id| self.journal.stage(&run.id, id).ok().flatten())
                    .filter(|stage| stage.status == StageStatus::Done)
                    .map(|stage| {
                        let level = attempts
                            .iter()
                            .rev()
                            .find(|attempt| {
                                attempt.stage_id == stage.id
                                    && attempt.status == AttemptStatus::Succeeded
                            })
                            .and_then(|attempt| attempt.test_level.as_ref())
                            .map(|level| level.level.as_str())
                            .unwrap_or("unknown");
                        format!("- {} '{}' (ran at {level})", stage.id.0, stage.title)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !stages.is_empty() {
            out.push(format!(
                "Stages of this plan (id, title, the testing level they ran at):\n{}",
                stages.join("\n")
            ));
        }
        out.push(format!(
            "What to do:\n\
             1. Find the culprit stage: the plan's commits are `git log --oneline {forked}..HEAD` in your checkout (each worker's merge names its branch). Bisect with the failing command (`git bisect start HEAD {forked}`, then `git bisect run <failing command>`), or start from the files the failure points at.\n\
             2. A small failure (a test to update, a missed case, a lint): fix it here with a test that fails before your fix and passes after, and commit.\n\
             3. A larger failure: do not fix it here. Propose a fix stage for it: `sambl plan add --run {run_id} --kind implementor --title '...' --spec '...' --proposed`, and name it in your summary.\n\
             4. A miss (the culprit stage ran at a testing level too low to catch the failure): propose a risky path so later stages touching those files test at the level that would have caught it: `sambl workspace knowledge miss --run {run_id} --stage <culprit stage id> --check '<failing command>' --file <changed file>...`.\n\
             5. Run the final checks again with `sambl check run --final`: Sambl runs them as a job and the command blocks, printing progress, until they end (never sleep-poll; `sambl check status` and `sambl check log` show a check). Repeat until they pass or only proposed fix stages remain.\n\
             6. Finish with `sambl worker done`: succeeded when the checks pass, else failed, with the fix stages you proposed in the summary."
        ));
        Ok(format!("{}\n", out.join("\n")))
    }

    // ------------------------------------------------------------------
    // A verification the plan branch moved past
    // ------------------------------------------------------------------

    /// Whether `check` is a passing final verification of its plan: the
    /// Verify plan stage's own checks, or `sambl check run --final` of the
    /// agent that stage started.
    fn verifies_plan(&self, check: &Check) -> bool {
        if check.status != CheckState::Pass || check.mode.is_none() {
            return false;
        }
        match check.purpose {
            CheckPurpose::FinalVerification => true,
            CheckPurpose::Attempt => check.stage_id.as_ref().is_some_and(|stage_id| {
                self.stage_for_run(&check.run_id, stage_id)
                    .is_ok_and(|stage| Self::is_auto_verify(&stage))
            }),
            CheckPurpose::AfterLanding => false,
        }
    }

    /// The latest passing final verification of `run_id`, if any.
    pub(crate) fn last_verification(&self, run_id: &RunId) -> Result<Option<Check>, DaemonError> {
        Ok(self
            .journal
            .checks_of_run(run_id)?
            .into_iter()
            .rev()
            .find(|check| self.verifies_plan(check)))
    }

    /// The latest passing Verify plan check of `run_id`: the evidence an
    /// incremental verification compares its trees with. A worker's
    /// `sambl check run --final` is not: its checkout may hold uncommitted
    /// changes.
    fn last_verify_pass(&self, run_id: &RunId) -> Result<Option<Check>, DaemonError> {
        Ok(self
            .journal
            .checks_of_run(run_id)?
            .into_iter()
            .rev()
            .find(|check| {
                check.purpose == CheckPurpose::FinalVerification && check.status == CheckState::Pass
            }))
    }

    /// Whether the user's request for a full verification of `stage_id`
    /// still stands: the latest of its checks that was asked to run in
    /// full did not pass, and none passed since.
    fn full_run_pending(&self, run_id: &RunId, stage_id: &StageId) -> Result<bool, DaemonError> {
        for check in self.journal.checks_of_run(run_id)?.into_iter().rev() {
            if check.purpose != CheckPurpose::FinalVerification
                || check.stage_id.as_ref() != Some(stage_id)
            {
                continue;
            }
            if check.status == CheckState::Pass {
                return Ok(false);
            }
            if check.full_requested {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The plan branches of `run` that moved past what `check` verified:
    /// (repo, verified commit, commits since). A repo whose tip has the
    /// verified tree, or whose new commits are all on its base (a landing
    /// brought the base in), is not listed; nor is one Git cannot answer for.
    pub(crate) fn stale_verification(run: &Run, check: &Check) -> Vec<(String, String, u32)> {
        let mut stale = Vec::new();
        for plan in &run.branches {
            let Some(verified) = check.commit_in(&plan.repo) else {
                continue;
            };
            // The common case, with no Git process: the tip is what ran.
            let checkout = if plan.worktree.is_empty() {
                multirepo::join_rel(Path::new(&run.root), &plan.repo)
            } else {
                PathBuf::from(&plan.worktree)
            };
            if worktrees::branch_tip_from_files(&checkout, &plan.plan_branch).as_deref()
                == Some(verified)
            {
                continue;
            }
            let Some(repo) = Self::repo_dir(run, &plan.repo) else {
                continue;
            };
            let since = worktrees::rev_parse(&repo, &format!("refs/heads/{}", plan.plan_branch))
                .and_then(|tip| {
                    worktrees::unverified_commits(
                        &repo,
                        verified,
                        &tip,
                        &format!("refs/heads/{}", plan.base_branch),
                    )
                });
            match since {
                Ok(0) => {}
                Ok(since) => stale.push((plan.repo.clone(), verified.to_string(), since)),
                Err(error) => {
                    tracing::warn!(run = %run.id.0, repo = %plan.repo, %error, "could not compare the plan tip with its verification");
                }
            }
        }
        stale
    }

    /// "verified at <sha>, N commits since", per repo.
    pub(crate) fn stale_verification_text(stale: &[(String, String, u32)]) -> String {
        stale
            .iter()
            .map(|(repo, verified, since)| {
                let text = verified_since_text(verified, *since);
                if repo.is_empty() {
                    text
                } else {
                    format!("{repo}: {text}")
                }
            })
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Queue the Verify plan stage of `run` again when its plan branch got
    /// commits after the stage passed (a stage added or retried and merged, a
    /// resolve stage): the verification is stale. It goes last and runs once
    /// the other stages are done. Decided from the plan tips against the
    /// commits the latest passing verification checked; a removed Verify plan
    /// stage stays removed, a skipped one skipped.
    pub(crate) fn requeue_stale_verification(
        &mut self,
        run: &Run,
    ) -> Result<Vec<u64>, DaemonError> {
        if run.is_session() || run.archived || run.branches.is_empty() {
            return Ok(Vec::new());
        }
        let stages = self.journal.stages_of_run(&run.id)?;
        let Some(stage) = run
            .pipeline
            .stages
            .iter()
            .filter_map(|id| stages.iter().find(|stage| stage.id == *id))
            .find(|stage| Self::is_auto_verify(stage))
            .cloned()
        else {
            return Ok(Vec::new());
        };
        if stage.status != StageStatus::Done || self.active_attempt(&run.id, &stage.id)?.is_some() {
            return Ok(Vec::new());
        }
        let testing = self.effective_testing_of(run)?;
        if testing.final_verification_mode.value == FinalVerificationMode::None
            || testing.final_verification_when.value != FinalVerificationWhen::BeforeLanding
        {
            return Ok(Vec::new());
        }
        let Some(check) = self.last_verification(&run.id)? else {
            return Ok(Vec::new());
        };
        let stale = Self::stale_verification(run, &check);
        if stale.is_empty() {
            return Ok(Vec::new());
        }
        // The stage's own checks failed at this tip since, and its agent
        // finished the stage: that tip had its run; queueing it again would
        // only repeat it.
        let failed_since = self
            .journal
            .checks_of_run(&run.id)?
            .into_iter()
            .rev()
            .take_while(|other| other.id != check.id)
            .find(|other| {
                other.purpose == CheckPurpose::FinalVerification
                    && matches!(other.status, CheckState::Fail | CheckState::Timeout)
            });
        if failed_since.is_some_and(|failed| Self::stale_verification(run, &failed).is_empty()) {
            return Ok(Vec::new());
        }
        let text = Self::stale_verification_text(&stale);
        tracing::info!(run = %run.id.0, stage = %stage.id.0, check = %check.id, %text, "verify plan stage queued again");
        let mut seqs = vec![self.journal.append(&Event::StageUpdated {
            run_id: run.id.clone(),
            stage_id: stage.id.clone(),
            status: StageStatus::Queued,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        })?];
        let last = run.pipeline.stages.len().saturating_sub(1);
        if run.pipeline.stages.last() != Some(&stage.id) {
            seqs.push(self.journal.append(&Event::StageMoved {
                run_id: run.id.clone(),
                stage_id: stage.id.clone(),
                to: last,
            })?);
        }
        seqs.extend(self.check_message(
            &run.id,
            "orchestrator".into(),
            "verify_requeued",
            format!("{} runs again", stage.title),
            format!(
                "The plan branch moved on after the final verification passed ({}: {text}). {} is queued again, last in the plan, and runs once the other stages are done.",
                check.id, stage.title
            ),
            Some(stage.id.clone()),
            None,
        )?);
        Ok(seqs)
    }

    /// `RunLand` landed commits the latest passing verification did not
    /// check: tell the orchestrator, so the landing is on record.
    pub(crate) fn land_unverified_notice(
        &mut self,
        run_id: &RunId,
        check_id: &str,
        stale: &[(String, String, u32)],
    ) -> Result<Vec<u64>, DaemonError> {
        let text = Self::stale_verification_text(stale);
        self.check_message(
            run_id,
            "orchestrator".into(),
            "land_unverified",
            "Landed past the final verification".into(),
            format!(
                "The plan was landed with commits its latest passing final verification did not check ({check_id}: {text}). A passed Verify plan that went stale does not hold Land; the user decided."
            ),
            None,
            None,
        )
    }

    // ------------------------------------------------------------------
    // After landing
    // ------------------------------------------------------------------

    /// After `RunLand`: when the plan verifies after landing, check what
    /// landed (`RunLanded` events after `since`) in checkouts of its own, in
    /// the background.
    pub(crate) fn check_after_landing(
        &mut self,
        run_id: &RunId,
        since: u64,
    ) -> Result<Vec<u64>, DaemonError> {
        self.after_landing_check(run_id, since, false)
    }

    /// [`Daemon::check_after_landing`]; `here`: run it on this PC or the
    /// check host even in a workspace that verifies in the cloud (`plan
    /// verify-locally`), where it is held otherwise.
    pub(crate) fn after_landing_check(
        &mut self,
        run_id: &RunId,
        since: u64,
        here: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(run) = self.run_by_id(run_id) else {
            return Ok(Vec::new());
        };
        let testing = self.effective_testing_of(&run)?;
        if testing.final_verification_mode.value == FinalVerificationMode::None
            || testing.final_verification_when.value != FinalVerificationWhen::AfterLanding
        {
            return Ok(Vec::new());
        }
        let mut landed: Vec<Landed> = Vec::new();
        for event in self.journal.read_after(since, 10_000)? {
            if let Event::RunLanded {
                run_id: landed_run,
                repo,
                base_branch,
                from,
                to,
                ..
            } = event.event
            {
                if landed_run == *run_id {
                    // Landed again: the base before the first landing stays.
                    let from = landed
                        .iter()
                        .find(|known| known.repo == repo)
                        .map(|known| known.from.clone())
                        .unwrap_or(from);
                    landed.retain(|known| known.repo != repo);
                    landed.push(Landed {
                        repo,
                        base: base_branch,
                        from,
                        tip: to,
                    });
                }
            }
        }
        if landed.is_empty() {
            return Ok(Vec::new());
        }
        // A workspace that verifies in the cloud checks it in a cloud
        // session (`cloud_verify`).
        if !here {
            if let Some(seqs) = self.after_landing_in_cloud(&run, &testing, &landed)? {
                return Ok(seqs);
            }
        }
        self.start_after_landing_check(&run, &testing, &landed)
    }

    /// What `run` landed, per repo, from its plan branches' landing records.
    pub(crate) fn landed_of(run: &Run) -> Vec<Landed> {
        run.branches
            .iter()
            .filter_map(|plan| {
                let landing = plan.landed.as_ref()?;
                Some(Landed {
                    repo: plan.repo.clone(),
                    base: plan.base_branch.clone(),
                    from: landing.from.clone(),
                    tip: landing.to.clone(),
                })
            })
            .collect()
    }

    /// Check out each landed repo's tip detached under
    /// `<worktree base>/sambl-checks/<journal id>/<check id>` and run the
    /// final verification there.
    pub(crate) fn start_after_landing_check(
        &mut self,
        run: &Run,
        testing: &EffectiveTesting,
        landed: &[Landed],
    ) -> Result<Vec<u64>, DaemonError> {
        self.start_after_landing_check_of(run, testing, landed, None)
            .map(|(seqs, _)| seqs)
    }

    /// [`Daemon::start_after_landing_check`]; `remainder`: only the commands
    /// a cloud session left (`(_, false)`: none of them is planned here, so
    /// nothing started).
    pub(crate) fn start_after_landing_check_of(
        &mut self,
        run: &Run,
        testing: &EffectiveTesting,
        landed: &[Landed],
        remainder: Option<AfterLandingRemainder>,
    ) -> Result<(Vec<u64>, bool), DaemonError> {
        let id = self.fresh_id("check");
        let root = self
            .worktree_base_of(run)
            .join("sambl-checks")
            .join(&self.instance_id)
            .join(&id);
        let multi = landed.iter().any(|landed| !landed.repo.is_empty());
        let mut repos: Vec<(String, PathBuf)> = Vec::new();
        let mut bases = Vec::new();
        let mut cleanup = Vec::new();
        let mut skipped = Vec::new();
        let mut preamble = String::new();
        for Landed {
            repo: rel,
            base,
            from,
            tip,
        } in landed
        {
            let Some(repo) = Self::repo_dir(run, rel) else {
                skipped.push(format!("{rel}: its checkout is gone"));
                continue;
            };
            let dest = if rel.is_empty() {
                root.clone()
            } else {
                multirepo::join_rel(&root, rel)
            };
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match worktrees::create_detached(&repo, &dest, tip) {
                Ok(()) => {
                    preamble.push_str(&format!(
                        "# {} at {tip} ({base} after landing) checked out in {}\n",
                        if rel.is_empty() { "the repo" } else { rel },
                        dest.display()
                    ));
                    cleanup.push((repo, dest.clone()));
                    // What landed: the tip against the base before it.
                    bases.push(BaseRef {
                        repo: rel.clone(),
                        dir: dest.clone(),
                        rev: from.clone(),
                    });
                    if multi {
                        repos.push((rel.clone(), dest));
                    }
                }
                Err(error) => skipped.push(format!("{rel}: could not check out {tip}: {error}")),
            }
        }
        if cleanup.is_empty() {
            return Ok((Vec::new(), false));
        }
        let mut planned = self.final_commands(run, testing, &root, &repos)?;
        let mut started_by = "daemon".to_string();
        if let Some(remainder) = remainder {
            planned
                .commands
                .retain(|step| remainder.only.contains(&step.command.trim().to_string()));
            preamble = format!("{}{preamble}", remainder.preamble);
            started_by = remainder.started_by;
        }
        if planned.commands.is_empty() {
            for (repo, path) in &cleanup {
                let _ = worktrees::prune_checkout(Some(repo), path);
            }
            let _ = std::fs::remove_dir(&root);
            return Ok((Vec::new(), false));
        }
        let mut steps = self.setup_steps(run, &root, &repos);
        steps.extend(planned.commands);
        skipped.extend(planned.skipped);
        let seqs = self.start_check(NewCheck {
            id,
            run_id: run.id.clone(),
            purpose: CheckPurpose::AfterLanding,
            stage_id: None,
            attempt_id: None,
            agent: None,
            level: None,
            mode: Some(testing.final_verification_mode.value),
            commands: steps,
            skipped,
            commit: landed.first().map(|landed| landed.tip.clone()),
            // Each landed tip, so the release train finds the check of a
            // plan's landing in any of its repos.
            repo_commits: if multi {
                landed
                    .iter()
                    .map(|landed| CheckedCommit {
                        repo: landed.repo.clone(),
                        commit: landed.tip.clone(),
                    })
                    .collect()
            } else {
                Vec::new()
            },
            trees: Vec::new(),
            full_requested: false,
            timeout: Self::check_timeout(testing, None),
            started_by,
            done: Vec::new(),
            preamble,
            failed: None,
            cleanup,
            place: CheckWhere::Auto,
            root,
            repos,
            bases,
            evidence: HashMap::new(),
            recheck: Vec::new(),
        })?;
        Ok((seqs, true))
    }

    /// An after-landing check ended: a failure raises the plan's
    /// `after-landing-check` item and tells the orchestrator; a pass clears it.
    fn after_landing_finished(&mut self, check: &Check) -> Result<Vec<u64>, DaemonError> {
        let run_id = &check.run_id;
        let title = self
            .run_by_id(run_id)
            .map_or_else(|| run_id.0.clone(), |run| run.title);
        let item_id = after_landing_check_attention_id(run_id);
        let mut seqs = Vec::new();
        match check.status {
            CheckState::Pass => {
                seqs.extend(self.clear_attention(&item_id)?);
                seqs.extend(self.check_message(
                    run_id,
                    "orchestrator".into(),
                    "after_landing_passed",
                    format!("{title}: checks after landing passed"),
                    format!("The checks of the landed base passed.\n{}", report(check)),
                    None,
                    None,
                )?);
            }
            CheckState::Fail | CheckState::Timeout => {
                let label = format!(
                    "Checks after landing {title} failed: {}. Nothing was reverted. Fix it in this plan or in a new plan?",
                    summary_line(check)
                );
                seqs.push(self.journal.append(&Event::AttentionUpserted {
                    item: AttentionItem {
                        id: item_id.clone(),
                        label,
                        run_id: Some(run_id.clone()),
                        kind: Some(ATTENTION_AFTER_LANDING_CHECK.into()),
                        log_path: Some(check.log_path.clone()),
                        check_id: Some(check.id.clone()),
                        ..AttentionItem::default()
                    },
                })?);
                seqs.extend(self.check_message(
                    run_id,
                    "orchestrator".into(),
                    "after_landing_failed",
                    format!("{title}: checks after landing failed"),
                    format!(
                        "The plan is landed, and the checks of the landed base failed. Nothing was reverted, and nothing must be: fix forward. The user was asked where the fix stage goes (this plan, landing again, or a new plan); ask them if they have not answered, then run `sambl check fix --check {} --target this-plan|new-plan` with their answer.\n{}",
                        check.id,
                        report(check)
                    ),
                    None,
                    Some(item_id),
                )?);
            }
            CheckState::Interrupted | CheckState::Cancelled => {
                seqs.extend(self.check_message(
                    run_id,
                    "orchestrator".into(),
                    "after_landing_stopped",
                    format!("{title}: checks after landing did not finish"),
                    format!(
                        "The checks of the landed base did not finish ({}). Run them again from the plan's Checks view.",
                        summary_line(check)
                    ),
                    None,
                    None,
                )?);
            }
            CheckState::Running => {}
        }
        Ok(seqs)
    }

    /// `CheckProposeFix`: a proposed stage that fixes the failed
    /// after-landing check, in the landed plan or a new plan.
    pub(crate) fn propose_check_fix(
        &mut self,
        check_id: &str,
        target: FixTarget,
    ) -> Result<(RunId, StageId, Vec<u64>), DaemonError> {
        let reject = DaemonError::Rejected;
        let check = self
            .journal
            .check(check_id)?
            .ok_or_else(|| reject(format!("unknown check {check_id}")))?;
        if check.purpose != CheckPurpose::AfterLanding
            || !matches!(check.status, CheckState::Fail | CheckState::Timeout)
        {
            return Err(reject(format!(
                "{check_id} is not a failed check after landing"
            )));
        }
        let run = self
            .run_by_id(&check.run_id)
            .ok_or_else(|| reject(format!("unknown run {}", check.run_id.0)))?;
        let failing = check
            .failing_command
            .clone()
            .unwrap_or_else(|| "the checks".into());
        let spec = format!(
            "After plan '{}' ({}) landed, Sambl checked the landed base (commit {}) and it failed. Nothing was reverted: fix forward.\n{}\n\
             Reproduce the failure first, then fix it with a test that fails before the fix and passes after. Find the change that broke it among the landed commits (`git log` of the base; bisect with the failing command if it is not obvious). When done, run the check again with `sambl check run --final`.",
            run.title,
            run.id.0,
            check.commit.as_deref().unwrap_or("unknown"),
            report(&check),
        );
        let title: String = format!("Fix after landing: {failing}")
            .chars()
            .take(120)
            .collect();
        let mut seqs = Vec::new();
        let target_run = match target {
            FixTarget::ThisPlan => run.id.clone(),
            FixTarget::NewPlan => {
                seqs.extend(self.execute(Command::RunCreate {
                    by: None,
                    parent: None,
                    waits: Vec::new(),
                    workspace_name: None,
                    testing: Default::default(),
                    name: format!("Fix after landing {}", run.title),
                    root: run.root.clone(),
                    base_branches: Vec::new(),
                })?);
                self.journal
                    .runs()?
                    .into_iter()
                    .rev()
                    .find(|candidate| candidate.id != run.id && !candidate.is_session())
                    .map(|created| created.id)
                    .ok_or_else(|| reject("the new plan was not created".into()))?
            }
        };
        seqs.extend(self.execute(Command::PlanAddStage {
            run_id: target_run.clone(),
            stage_kind: StageKind::Implementor,
            title,
            spec,
            after: None,
            as_proposed: true,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })?);
        let stage_id = self
            .journal
            .run(&target_run)?
            .and_then(|run| run.pipeline.stages.last().cloned())
            .ok_or_else(|| reject("the fix stage was not added".into()))?;
        seqs.extend(self.clear_attention(&after_landing_check_attention_id(&run.id))?);
        let target_title = self
            .run_by_id(&target_run)
            .map_or_else(|| target_run.0.clone(), |run| run.title);
        seqs.extend(self.check_message(
            &target_run,
            "orchestrator".into(),
            "fix_stage_proposed",
            format!("Fix stage proposed: {failing}"),
            format!(
                "The user chose to fix the failed check after landing '{}' in '{target_title}'. Sambl proposed stage {} for it; review its spec and accept it{}.",
                run.title,
                stage_id.0,
                if target == FixTarget::ThisPlan {
                    ", then land the plan again once it is done"
                } else {
                    ""
                }
            ),
            Some(stage_id.clone()),
            None,
        )?);
        Ok((target_run, stage_id, seqs))
    }

    /// `CheckRerun`: start a finished check again the way it first ran;
    /// `full`: a Verify plan check skips no unchanged repo.
    pub(crate) fn rerun_check(
        &mut self,
        check_id: &str,
        full: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let reject = DaemonError::Rejected;
        let check = self
            .journal
            .check(check_id)?
            .ok_or_else(|| reject(format!("unknown check {check_id}")))?;
        if check.status == CheckState::Running {
            return Err(reject(format!("{check_id} is still running")));
        }
        let run = self
            .run_by_id(&check.run_id)
            .ok_or_else(|| reject(format!("unknown run {}", check.run_id.0)))?;
        match check.purpose {
            CheckPurpose::FinalVerification => {
                let stage_id = check
                    .stage_id
                    .clone()
                    .ok_or_else(|| reject("the check has no stage".into()))?;
                let stage = self.stage_for_run(&run.id, &stage_id)?;
                if matches!(stage.status, StageStatus::Running) {
                    return Err(reject(format!(
                        "{} is running; wait for it to end",
                        stage.title
                    )));
                }
                // Retry the stage: its dispatch runs the checks again. A
                // passed one is queued again first (as when it goes stale).
                let mut seqs = Vec::new();
                if stage.status == StageStatus::Done {
                    seqs.push(self.journal.append(&Event::StageUpdated {
                        run_id: run.id.clone(),
                        stage_id: stage_id.clone(),
                        status: StageStatus::Queued,
                        progress: 0.0,
                        done_items: 0,
                        total_items: 0,
                    })?);
                }
                if full {
                    self.checks.full_requested.insert(run.id.clone());
                }
                seqs.extend(self.execute(Command::PlanUpdateStage {
                    run_id: run.id.clone(),
                    stage_id,
                    status: StageStatus::Running,
                    progress: 0.0,
                    done_items: 0,
                    total_items: 0,
                })?);
                Ok(seqs)
            }
            CheckPurpose::AfterLanding => {
                let testing = self.effective_testing_of(&run)?;
                let landed = Self::landed_of(&run);
                if landed.is_empty() {
                    return Err(reject(format!("{} has not landed", run.title)));
                }
                self.start_after_landing_check(&run, &testing, &landed)
            }
            CheckPurpose::Attempt => Err(reject(
                "a worker's check runs again with `sambl check run` from its session".into(),
            )),
        }
    }

    /// The running final-verification check of `run_id`, if any.
    pub(crate) fn running_final_check(&self, run_id: &RunId) -> Result<Option<Check>, DaemonError> {
        Ok(self
            .journal
            .checks_of_run(run_id)?
            .into_iter()
            .find(|check| {
                check.status == CheckState::Running
                    && check.purpose == CheckPurpose::FinalVerification
            }))
    }
}
