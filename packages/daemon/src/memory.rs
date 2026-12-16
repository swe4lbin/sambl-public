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
//! the free commit beyond the daemon floor (`commit_floor_mb`, see
//! [`floors`]), which is left to the daemon and the rest of the machine.
//! When commit runs short, a tree's allocation fails, not the daemon's.
//!
//! Heavy work stops earlier, at the heavy floor (the daemon floor plus
//! `agent_commit_reserve_mb`), so the agent CLIs and their shells keep
//! running when a build fills the machine (docs/investigations/
//! oom-2026-12-04.md, "Memory tiers and floors"). Every check and setup
//! command is a heavy job, and every pane gets a heavy tier of its own:
//! the watch moves each of the pane's heavy processes (cargo, node, ...:
//! `sambl_natives::memory::classify`) into a new job of that tier, so a
//! cargo that made its own job first cannot take the tier with it
//! (`sambl_natives::memory::HeavyJob`). On every resize the commit above
//! the heavy floor is split between the heavy jobs, each pane's tier
//! counting as one ([`heavy_limits`]); each keeps what it commits.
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
//! command: at most one per pane every [`MEMORY_NOTICE_EVERY`], and none
//! to a pane whose agent is gone ([`memory_notice_due`]). A budget hit goes
//! to the pane whose tree made the allocation.
//! Nothing is failed or killed: the agent decides what to do next. Jobs
//! have no kill-on-close, so a daemon restart leaves them alone.
//!
//! Heavy work also looks before it starts ([`admit`]): a worker's start,
//! a check about to run its commands on this PC and a worker's `repo add`
//! setup command wait in their queue ("waiting: memory, X free, Y needed")
//! while the free commit (plus what the page file can still grow, see
//! [`crate::pagefile`]; no more than the room left in the budget) is
//! below their floor plus their estimate, or the available RAM below half
//! the floor, and start by itself once it fits. The floor is the heavy
//! floor; for a worker at least the dispatch reserve
//! (`dispatch_memory_reserve_mb`, 0 = never waits). A worker's estimate is
//! `worker_memory_estimate_mb`; a check's or setup command's comes from the
//! peaks of the command's last runs ([`estimate_for`],
//! `check_memory_estimate_mb`, 0 = never waits). With nothing of Sambl
//! running that could free memory a worker starts anyway, while 1 GiB is
//! free above the floor. A check or setup command never starts under its
//! estimate ([`admit_heavy`]: its job's start limit, shared with the busy
//! heavy jobs, must cover it), each command of a check asks again before
//! it runs, and once held it starts only after the room held for
//! [`MEMORY_SETTLE`]. A check whose command was refused memory through the
//! machine's fault waits for more than the limit it hit, settled and
//! backing off ([`retry_settle`]), and runs it again once; refused again it
//! fails for the environment ([`env_failure`]). A long wait raises one
//! `memory-wait` brief (`memory_wait`). A held start and a budget hit
//! log the machine's memory in one line ([`MemoryState`]).
//!
//! Queued wakes of agent panes (after a restart, for messages, retries)
//! wait too ([`wake_allowed`]): one starts only while the free commit
//! covers the daemon floor plus [`AGENT_START_COMMIT`] for it and for each
//! agent still starting, so a restart no longer resumes every pane into a
//! full machine. A wake the user asks for starts at once.

use crate::pagefile::Headroom;
use crate::{Daemon, DaemonError};
use sambl_natives::memory::{
    complete_heavy_hit, complete_hit, HeavyJob, LimitHit, MemoryJob, MemoryStatus, MemoryWatch,
    MIN_HEAVY_LIMIT,
};
use sambl_wire::{
    memory_limit_attention_id, AgentId, AttemptStatus, AttentionItem, CheckCommand, CheckStepKind,
    Event, GlobalSettings, MemoryLimits, OrchestrationMessage, Run, RunId,
    AGENT_COMMIT_RESERVE_PER_PANE_MB, ATTENTION_MEMORY_LIMIT, DEFAULT_AGENT_COMMIT_RESERVE_MB,
    DEFAULT_CHECK_MEMORY_ESTIMATE_MB, DEFAULT_COMMIT_FLOOR_MB, DEFAULT_DISPATCH_MEMORY_RESERVE_MB,
    DEFAULT_FINAL_CHECK_MEMORY_ESTIMATE_MB, DEFAULT_PAGEFILE_DISK_MARGIN_MB,
    DEFAULT_TOKEN_LEAK_WARN_TOKENS, DEFAULT_WORKER_MEMORY_ESTIMATE_MB,
    MAX_AUTO_AGENT_COMMIT_RESERVE_MB,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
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

/// How often the maintenance thread sizes the budget and the heavy jobs to
/// the machine again (also whenever a heavy job starts or ends).
const BUDGET_RESIZE_EVERY: Duration = Duration::from_secs(2);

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
    /// Each live agent's heavy tier, nested in its pane job, by agent id.
    heavy: HashMap<String, HeavyJob>,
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
    /// Jobs of running checks (see `checks`) and their caps (0 = none), by
    /// check id.
    checks: HashMap<String, (Arc<MemoryJob>, u64)>,
    /// Those of them that run light commands only: not heavy jobs, they
    /// keep their cap ([`LIGHT_COMMAND_PEAK`]).
    light_checks: HashSet<String>,
    /// Jobs of running setup commands and their caps: gone once their
    /// command's job is dropped.
    setups: Vec<(Weak<MemoryJob>, u64)>,
    /// The first hit of each running check, by check id.
    check_hits: HashMap<String, LimitHit>,
    /// Tests: the free memory dispatch sees, instead of the machine's.
    probe: Option<MemoryProbe>,
    /// Tests: the machine's memory, instead of the real one.
    status_probe: Option<StatusProbe>,
    /// When the budget was last sized to the machine.
    resized_at: Option<Instant>,
    /// Starts held for memory ("run-7", "check-12", "setup attempt-9
    /// web"): logged once until they start, and listed by the
    /// `memory-wait` brief.
    pub(crate) held: HashMap<String, Held>,
    /// The machine's free commit when each running check's first hit was
    /// read, by check id ([`env_oom`]).
    check_hit_free: HashMap<String, Option<u64>>,
    /// Peak commit of the last runs of each command ([`estimate_for`]),
    /// oldest first, by (workspace, command text): check commands (seeded
    /// from the journal at startup) and setup commands.
    peaks: HashMap<(String, String), Vec<u64>>,
    /// The `memory-wait` brief (`memory_wait`).
    pub(crate) wait_brief: crate::memory_wait::WaitBrief,
    /// The kernel token leak's latest reading (`token_leak`).
    pub(crate) token_leak: crate::token_leak::TokenLeakWatch,
    /// When each pane's agent was last told about a memory-limit hit
    /// (daemon clock ms), by pane ([`memory_notice_due`]).
    notified: HashMap<String, u64>,
    /// Tests: the settle time of a held start, instead of [`MEMORY_SETTLE`].
    pub(crate) settle: Option<Duration>,
    /// The page files' last reading, for the growth the gates count
    /// ([`crate::pagefile`]).
    pagefile: crate::pagefile::PagefileCache,
    /// The disk margin of that growth (`pagefile_disk_margin_mb`) as last
    /// read with the settings, for log lines ([`Self::state`]).
    pagefile_margin: Option<u64>,
}

/// A start held for memory, as the `memory-wait` brief lists it.
#[derive(Debug, Clone)]
pub(crate) struct Held {
    /// What waits: "check-12 (a check)", "stage 'Build' (a worker)".
    pub what: String,
    pub run_id: RunId,
    /// The wait it shows ("waiting: memory, ...").
    pub reason: String,
    /// Awake ms (`CheckRunner::awake`) it started waiting.
    pub since: u64,
    /// Awake ms it was last seen still waiting: one not seen for
    /// [`HELD_STALE`] is gone (a setup whose CLI gave up asking).
    pub seen: u64,
    /// Awake ms since when it fits without a break: it starts once that
    /// lasted `settle` ([`MEMORY_SETTLE`]); `None` while short.
    pub fits_since: Option<u64>,
    /// How long it must keep fitting before it starts, in ms (0: at once).
    pub settle: u64,
}

/// A held start not looked at again for this long no longer waits.
pub(crate) const HELD_STALE: Duration = Duration::from_secs(180);

/// Free memory for a starting worker; `None` = unknown.
pub(crate) type MemoryProbe = Arc<dyn Fn() -> Option<FreeMemory> + Send + Sync>;

/// The machine's memory; `None` = unknown.
pub(crate) type StatusProbe = Arc<dyn Fn() -> Option<MemoryStatus> + Send + Sync>;

/// The machine's memory and the budget's use, for one log line:
/// `ram_free=1.2 GiB commit_free=800 MiB commit_limit=34.1 GiB
/// budget_used=20.3 GiB budget=21.1 GiB`.
pub(crate) struct MemoryState {
    status: Option<MemoryStatus>,
    /// What the page files can still grow ([`crate::pagefile::growth_room`]).
    growth: crate::pagefile::Growth,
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
        if self.growth.bytes > 0 {
            write!(f, " pagefile_growth={}", size(self.growth.bytes))?;
        }
        if let Some(free) = self.growth.disk_free {
            write!(f, " pagefile_disk_free={}", size(free))?;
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

/// Free commit each tier leaves to the tiers above it, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Floors {
    /// What agents (and the budget) leave to the daemon and the rest of
    /// the machine (`commit_floor_mb`).
    pub daemon: u64,
    /// What heavy work leaves to the agents on top (`agent_commit_reserve_mb`).
    pub agents: u64,
}

impl Floors {
    /// Heavy work stops growing at this much free commit.
    pub fn heavy(&self) -> u64 {
        self.daemon.saturating_add(self.agents)
    }
}

/// The floors `settings` give with `awake_agents` live panes: the settings
/// when set (0 = none), else the automatic values
/// ([`DEFAULT_COMMIT_FLOOR_MB`]; [`DEFAULT_AGENT_COMMIT_RESERVE_MB`] plus
/// [`AGENT_COMMIT_RESERVE_PER_PANE_MB`] per pane, at most
/// [`MAX_AUTO_AGENT_COMMIT_RESERVE_MB`]), each automatic one at most a
/// sixteenth of the commit limit, so a small machine keeps room for work.
pub(crate) fn floors(
    settings: &GlobalSettings,
    status: Option<&MemoryStatus>,
    awake_agents: usize,
) -> Floors {
    let bound = |auto_mb: u64| {
        let auto = auto_mb << 20;
        match status {
            Some(status) if status.commit_limit > 0 => {
                auto.min(whole_mib(status.commit_limit / 16))
            }
            _ => auto,
        }
    };
    let daemon = match settings.commit_floor_mb {
        Some(mb) => mb.saturating_mul(1 << 20),
        None => bound(DEFAULT_COMMIT_FLOOR_MB),
    };
    let agents = match settings.agent_commit_reserve_mb {
        Some(mb) => mb.saturating_mul(1 << 20),
        None => bound(
            (DEFAULT_AGENT_COMMIT_RESERVE_MB
                + AGENT_COMMIT_RESERVE_PER_PANE_MB.saturating_mul(awake_agents as u64))
            .min(MAX_AUTO_AGENT_COMMIT_RESERVE_MB),
        ),
    };
    Floors { daemon, agents }
}

/// Limits for the heavy jobs (each pane's heavy job, each check's and each
/// setup command's), in the order of `used` (what each commits now) and
/// `caps` (each one's own cap; 0 = none): every job keeps what it commits,
/// and the free commit above the heavy floor is split evenly between the
/// jobs that commit something, plus one share the idle ones (nothing
/// committed) each may take, so a heavy command starting in any pane gets
/// room at once without idle panes holding shares of their own. Never
/// below [`MIN_HEAVY_LIMIT`], never above the cap. Unknown memory, or no
/// floors at all, leaves the caps.
pub(crate) fn heavy_limits(
    status: Option<&MemoryStatus>,
    floors: &Floors,
    used: &[u64],
    caps: &[u64],
) -> Vec<u64> {
    let Some(status) = status.filter(|_| floors.heavy() > 0) else {
        return caps.to_vec();
    };
    let above = status.commit_free.saturating_sub(floors.heavy());
    let busy = used.iter().filter(|used| **used > 0).count();
    let idle = used.len() - busy;
    let shares = (busy + usize::from(idle > 0)).max(1) as u64;
    let share = above / shares;
    used.iter()
        .zip(caps)
        .map(|(&used, &cap)| {
            let limit = whole_mib(used.saturating_add(share))
                .max(mib_up(used))
                .max(MIN_HEAVY_LIMIT);
            match cap {
                0 => limit,
                cap => limit.min(cap),
            }
        })
        .collect()
}

/// Whether heavy work (a check, a setup command, a worker's start) may
/// start now ([`admit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    /// It fits above its floor.
    Start,
    /// It waits in its queue: `free` is what the machine has, `needed` its
    /// floor plus its estimate; `ram` when only the RAM is short.
    Wait {
        free: FreeMemory,
        needed: u64,
        ram: bool,
    },
    /// Short, but nothing of Sambl runs that could free memory, and at
    /// least [`START_ANYWAY_ABOVE`] (or its estimate) is free above the
    /// floor: waiting would last for good.
    StartAnyway { free: FreeMemory, needed: u64 },
}

/// Short of its estimate with nothing of Sambl running that could free
/// memory, heavy work still starts with this much free above its floor
/// (or its estimate, when smaller); below it, it waits and the
/// `memory-wait` brief covers a wait that never ends.
pub(crate) const START_ANYWAY_ABOVE: u64 = 1 << 30;

/// Whether heavy work expected to need `estimate` bytes may start with
/// `free` (`None` = unknown: it starts) while `floor` bytes of commit must
/// stay free (the heavy floor; for a worker's start at least the dispatch
/// reserve). It starts when the free commit covers floor plus estimate and
/// the available RAM half the floor; otherwise it waits, unless nothing
/// that could free memory runs (`could_free`) and at least
/// `min(estimate, START_ANYWAY_ABOVE)` is free above the floor.
pub(crate) fn admit(
    free: Option<FreeMemory>,
    floor: u64,
    estimate: u64,
    could_free: bool,
) -> Admission {
    let Some(free) = free else {
        return Admission::Start;
    };
    let needed = floor.saturating_add(estimate);
    let commit_short = free.commit < needed;
    if !commit_short && free.ram >= floor / 2 {
        return Admission::Start;
    }
    if !could_free && free.commit.saturating_sub(floor) >= estimate.min(START_ANYWAY_ABOVE) {
        return Admission::StartAnyway { free, needed };
    }
    Admission::Wait {
        free,
        needed,
        ram: !commit_short,
    }
}

/// [`admit`] for a check's or setup command's start (run-405641): it also
/// waits while the limit its heavy job would start with is below its
/// estimate. That limit is its share of the commit above the floor, split
/// with the `busy` heavy jobs that commit something now ([`heavy_limits`]),
/// so the free commit must cover the floor plus the estimate once for it
/// and once for each busy job. Short of commit it never starts anyway: a
/// job started under its expected peak was refused memory at once
/// (check-405578, 2026-12-06: a 777 MiB limit for a 4.2 GiB estimate). Only
/// short RAM, with nothing running that could free memory, starts anyway.
pub(crate) fn admit_heavy(
    free: Option<FreeMemory>,
    floor: u64,
    estimate: u64,
    could_free: bool,
    busy: usize,
) -> Admission {
    let Some(free) = free else {
        return Admission::Start;
    };
    let needed = floor.saturating_add(estimate.saturating_mul(busy as u64 + 1));
    let commit_short = free.commit < needed;
    if !commit_short && free.ram >= floor / 2 {
        return Admission::Start;
    }
    if !commit_short && !could_free {
        return Admission::StartAnyway { free, needed };
    }
    Admission::Wait {
        free,
        needed,
        ram: !commit_short,
    }
}

/// A held check or setup command that fits again starts only once it kept
/// fitting this long (awake time): a reading taken right after a process
/// was refused memory shows its commit free for a moment, and on
/// 2026-12-06 checks re-admitted "after 0 s" failed again within seconds.
pub(crate) const MEMORY_SETTLE: Duration = Duration::from_secs(20);

/// The settle time before memory retry `retry` (1 = the first) of a check
/// command: `base` doubled for each retry after the first, so retries back
/// off instead of looping.
pub(crate) fn retry_settle(base: Duration, retry: u32) -> Duration {
    base.saturating_mul(1 << retry.saturating_sub(1).min(4))
}

/// What a cargo build, check, test or lint is expected to commit with no
/// history: this workspace's peaked at 1.2-3.3 GiB at -j 1 or 2
/// (2026-12-06).
pub(crate) const CARGO_COMMAND_PEAK: u64 = 3 << 30;

/// The same for `cargo fmt` and the like: small.
pub(crate) const SMALL_COMMAND_PEAK: u64 = 512 << 20;

/// The same for node tooling (npm, pnpm, vitest, ng, ...).
pub(crate) const NODE_COMMAND_PEAK: u64 = 2 << 30;

/// The same for a plain node script or `node --test` (the leak gate's
/// `node scripts/public-export/export.mjs --dry-run`, small node tests);
/// an e2e or verify script gets [`NODE_COMMAND_PEAK`]: it starts browsers
/// and daemons.
pub(crate) const NODE_SCRIPT_PEAK: u64 = 768 << 20;

/// A command expected to commit at most this much is light: it waits only
/// for the commit floor plus its estimate, not the heavy floor, and a
/// check of light commands only takes no heavy-job slot
/// ([`Daemon::command_light`]). On 2026-12-07 `cargo fmt --check` and the
/// leak gate waited for a 5.2 GiB heavy floor with 3.6 GiB free
/// (message-410476).
pub(crate) const LIGHT_COMMAND_PEAK: u64 = 1 << 30;

/// Why a check step is light ([`Daemon::step_light`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LightBy {
    /// The workspace marked it `[sambl light]` (`CheckCommand::light`).
    Mark,
    /// It is expected to commit at most [`LIGHT_COMMAND_PEAK`].
    Peak,
}

/// What `command` is expected to commit when it has no history, by its
/// kind: a cargo build, check, test, lint or doc run
/// [`CARGO_COMMAND_PEAK`], `cargo fmt` [`SMALL_COMMAND_PEAK`], a plain node
/// script [`NODE_SCRIPT_PEAK`], other node tooling [`NODE_COMMAND_PEAK`];
/// the heaviest of a chained command's parts. `None` when no kind is
/// known: the general default applies.
pub(crate) fn kind_default(command: &str) -> Option<u64> {
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, '&' | '|' | ';' | '(' | ')'))
        .filter(|word| !word.is_empty())
        .collect();
    let stem = |word: &str| -> String {
        let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
        let name = name.trim_matches(|c: char| c == '"' || c == '\'');
        name.strip_suffix(".exe")
            .or_else(|| name.strip_suffix(".cmd"))
            .unwrap_or(name)
            .to_ascii_lowercase()
    };
    let mut best: Option<u64> = None;
    for (at, &word) in words.iter().enumerate() {
        let peak = match stem(word).as_str() {
            "cargo" => {
                let sub = words[at + 1..]
                    .iter()
                    .find(|word| !word.starts_with('+') && !word.starts_with('-'));
                match sub.map(|&sub| stem(sub)).as_deref() {
                    Some(
                        "build" | "b" | "check" | "c" | "test" | "t" | "clippy" | "run" | "r"
                        | "doc" | "bench" | "nextest",
                    ) => Some(CARGO_COMMAND_PEAK),
                    Some(_) => Some(SMALL_COMMAND_PEAK),
                    None => None,
                }
            }
            "node" => {
                let heavy_script = words[at + 1..].iter().any(|word| {
                    let word = word.to_ascii_lowercase();
                    word.contains("e2e") || word.contains("verify")
                });
                Some(if heavy_script {
                    NODE_COMMAND_PEAK
                } else {
                    NODE_SCRIPT_PEAK
                })
            }
            "npm" | "pnpm" | "npx" | "yarn" | "vitest" | "jest" | "ng" | "tsc" => {
                Some(NODE_COMMAND_PEAK)
            }
            _ => None,
        };
        best = best.max(peak);
    }
    best
}

/// What an agent CLI commits while it starts: claude.exe peaked at
/// 500-760 MiB on 2026-12-04 (docs/investigations/oom-2026-12-04.md).
pub(crate) const AGENT_START_COMMIT: u64 = 768 << 20;

/// Whether a queued wake may start an agent now: the free commit (`None`:
/// unknown, it starts) covers the daemon floor (agents may use commit down
/// to it) plus `start` for this agent and for each of the `waking` ones
/// not ready yet, whose own start may not show in the reading yet. So
/// wakes go one at a time when memory is short.
pub(crate) fn wake_allowed(
    free: Option<FreeMemory>,
    floors: &Floors,
    start: u64,
    waking: usize,
) -> bool {
    free.is_none_or(|free| free.commit >= wake_needed(floors, start, waking))
}

/// Free commit a queued wake needs ([`wake_allowed`]).
fn wake_needed(floors: &Floors, start: u64, waking: usize) -> u64 {
    floors
        .daemon
        .saturating_add(start.saturating_mul(waking as u64 + 1))
}

/// The key a queued wake held for memory is listed under (`memory-wait`).
pub(crate) const WAKE_HOLD: &str = "wakes";

/// A pane's agent is told about its memory-limit hits at most this often;
/// later hits only update the attention item.
pub(crate) const MEMORY_NOTICE_EVERY: Duration = Duration::from_secs(10 * 60);

/// Whether a pane whose agent is alive (`live`) gets a message about a
/// memory-limit hit, its last one `since_last` ago (`None`: never). A
/// notice to a dead or waking agent only queued up: on 2026-12-04, 424 of
/// 1003 queued messages were such notices.
pub(crate) fn memory_notice_due(live: bool, since_last: Option<Duration>) -> bool {
    live && since_last.is_none_or(|since| since >= MEMORY_NOTICE_EVERY)
}

/// Least a command's estimate from history is.
const MIN_ESTIMATE: u64 = 256 << 20;

/// Peaks of a command kept for its estimate.
pub(crate) const ESTIMATE_RUNS: usize = 5;

/// What a check or setup command is expected to commit, from the peaks of
/// its last runs (oldest first; only the last [`ESTIMATE_RUNS`] count):
/// the largest times 1.25, at least 256 MiB; with no history `default`.
/// Never above `cap` (its memory cap; 0 = none).
pub(crate) fn estimate_for(peaks: &[u64], default: u64, cap: u64) -> u64 {
    let recent = &peaks[peaks.len().saturating_sub(ESTIMATE_RUNS)..];
    let estimate = match recent.iter().max() {
        Some(&peak) => mib_up(peak.saturating_add(peak / 4)).max(MIN_ESTIMATE),
        None => default,
    };
    match cap {
        0 => estimate,
        cap => estimate.min(cap),
    }
}

/// Whether the `memory-wait` brief is due: something has waited
/// `waiting_for` without a break, at least `brief_after` (zero = never),
/// and it was not raised for this wait yet.
pub(crate) fn wait_brief_due(waiting_for: Duration, brief_after: Duration, briefed: bool) -> bool {
    !briefed && !brief_after.is_zero() && waiting_for >= brief_after
}

/// Times a check that ran out of memory through the machine's fault is
/// queued again before it fails.
pub(crate) const MAX_OOM_RETRIES: u32 = 2;

/// Whether a process refused memory (`hit`) was refused through the
/// machine's fault, not the code's: the free commit when the hit was read
/// (`free_at_hit`) was under the heavy floor, or the limit it hit was below
/// its own cap (`cap`, 0 = none: lowered for the floor or the budget).
pub(crate) fn env_oom(
    hit: Option<&LimitHit>,
    cap: u64,
    free_at_hit: Option<u64>,
    floors: &Floors,
) -> bool {
    hit.is_some_and(|hit| {
        free_at_hit.is_some_and(|free| free < floors.heavy()) || cap == 0 || hit.limit < cap
    })
}

/// What a check thread is told about its command that just failed here
/// (`Daemon::answer_oom_asks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OomAnswer {
    /// No hit, or a hit at the check's own cap with memory free: the
    /// code's failure.
    Code,
    /// The machine's fault: wait for memory (at least `at_least` for the
    /// command: more than the limit it was refused at), then run it again.
    Retry { at_least: u64 },
    /// The machine's fault again after a retry, or retries used up: fail
    /// with this environment reason ([`env_failure`]).
    Environment(String),
}

/// The least a command refused memory at `limit` is retried with: the
/// limit plus a quarter, so it never starts again under what it already
/// needed (its estimate when that is more: `answer_memory_asks`).
pub(crate) fn retry_estimate(limit: u64) -> u64 {
    mib_up(limit.saturating_add(limit / 4))
}

/// What is short for a start, for people, when the commit is the
/// problem: "2.0 GiB free, 6.0 GiB needed (2.0 GiB heavy floor + 4.0 GiB
/// for a check)", with " each for it and 1 busy heavy job" when its share
/// is split ([`admit_heavy`]).
pub(crate) fn need_text(
    free: FreeMemory,
    needed: u64,
    floor: u64,
    name: &str,
    estimate: u64,
    what: &str,
    busy: usize,
) -> String {
    format!(
        "{}, {} needed ({} {name} + {} for {what}{})",
        free.text(),
        size(needed),
        size(floor),
        size(estimate),
        match busy {
            0 => String::new(),
            1 => " each for it and 1 busy heavy job".to_string(),
            busy => format!(" each for it and {busy} busy heavy jobs"),
        }
    )
}

/// The environment reason of a check command the machine refused memory
/// again (or whose retries are used up), with the numbers: "not enough
/// memory on this PC (the machine's, not the code's): `rustc.exe` was
/// refused memory at its 777 MiB limit (peak commit 688 MiB) with 4.8 GiB
/// commit free; heavy work keeps 3.5 GiB free; it ran 2 times, after
/// waiting for free memory before each retry".
pub(crate) fn env_failure(
    hit: &LimitHit,
    free_at_hit: Option<u64>,
    floors: &Floors,
    runs: u32,
) -> String {
    let image = if hit.image.is_empty() {
        "a process".to_string()
    } else {
        format!("`{}`", hit.image)
    };
    format!(
        "not enough memory on this PC (the machine's, not the code's): {image} was refused memory at its {} limit (peak commit {}) with {} commit free; heavy work keeps {} free; it ran {runs} times, after waiting for free memory before each retry",
        size(hit.limit),
        size(hit.peak_commit),
        free_at_hit.map_or_else(|| "unknown".to_string(), size),
        size(floors.heavy()),
    )
}

/// What is short for a start ([`Admission::Wait`]), for people: "2.0 GiB
/// free, 6.0 GiB needed (2.0 GiB heavy floor + 4.0 GiB for a check)", or
/// with only the RAM short "256 MiB RAM free, 1.0 GiB needed (half the
/// reserve)".
#[allow(clippy::too_many_arguments)]
fn shortfall(
    free: FreeMemory,
    needed: u64,
    ram: bool,
    floor: u64,
    name: &str,
    estimate: u64,
    what: &str,
    busy: usize,
) -> String {
    if ram {
        format!(
            "{} RAM free, {} needed (half the {name})",
            size(free.ram),
            size(floor / 2)
        )
    } else {
        need_text(free, needed, floor, name, estimate, what, busy)
    }
}

/// A plan's title for people, with its id.
fn plan_name(run: &Run) -> String {
    match run.title.trim() {
        "" => run.id.0.clone(),
        title => format!("\"{title}\" ({})", run.id.0),
    }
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FreeMemory {
    /// Free commit, the page file growth counted ([`crate::pagefile`]),
    /// and no more than the room left in the budget.
    pub commit: u64,
    /// Physical memory available.
    pub ram: u64,
    /// Of `commit`, what the page file's growth adds (0: none counted).
    pub growth: u64,
    /// Free space of the page file's volume, when its growth was read.
    pub disk_free: Option<u64>,
}

impl FreeMemory {
    /// Only the commit free now, without the page file's growth.
    pub(crate) fn now(self) -> Self {
        Self {
            commit: self.commit.saturating_sub(self.growth),
            growth: 0,
            ..self
        }
    }

    /// The free commit for people: "2.0 GiB free", or with growth counted
    /// "2.0 GiB free now, 26.8 GiB more as the pagefile grows (disk 36.8
    /// GiB free)".
    pub(crate) fn text(&self) -> String {
        if self.growth == 0 {
            return format!("{} free", size(self.commit));
        }
        format!(
            "{} free now{}",
            size(self.commit.saturating_sub(self.growth)),
            crate::pagefile::growth_text(self.growth, self.disk_free)
        )
    }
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

    /// The machine's memory now (the test probe's, else the real one).
    pub(crate) fn machine_status_now(&self) -> Option<MemoryStatus> {
        self.machine_status()
    }

    /// The machine's memory as the budget sees it ([`Self::live_status`]):
    /// none under test without a probe.
    pub(crate) fn live_status_now(&self) -> Option<MemoryStatus> {
        self.live_status()
    }

    /// What each live agent's tree commits now, by agent id.
    pub(crate) fn agent_commits(&self) -> Vec<(String, u64)> {
        self.jobs
            .iter()
            .map(|(agent, job)| (agent.clone(), job.commit().unwrap_or(0)))
            .collect()
    }

    /// Whether process `pid` is in the memory budget (one of Sambl's trees).
    pub(crate) fn in_budget(&self, pid: u32) -> bool {
        self.budget
            .as_ref()
            .is_some_and(|budget| budget.outer().unwrap_or(budget).contains(pid))
    }

    /// The machine's memory: the test probe's, else the real one.
    fn machine_status(&self) -> Option<MemoryStatus> {
        match &self.status_probe {
            Some(probe) => probe(),
            None => sambl_natives::memory::memory_status(),
        }
    }

    /// What the page files can still grow on a machine with `status`,
    /// leaving `margin` bytes of their disk (`None`: the default), from the
    /// last reading ([`crate::pagefile::PagefileCache`]).
    fn growth(&self, status: &MemoryStatus, margin: Option<u64>) -> crate::pagefile::Growth {
        let margin = margin.unwrap_or(DEFAULT_PAGEFILE_DISK_MARGIN_MB << 20);
        crate::pagefile::growth_room(self.pagefile.files().as_deref(), status.total_ram, margin)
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
        let status = self.machine_status();
        MemoryState {
            growth: status
                .map(|status| self.growth(&status, self.pagefile_margin))
                .unwrap_or_default(),
            status,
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

    /// A job for the commands of check `id`, capped at `limit` bytes; a
    /// heavy job (its limit follows [`heavy_limits`]) unless `light`; its
    /// hits are kept for [`Self::forget_check`].
    pub(crate) fn check_job(
        &mut self,
        id: &str,
        limit: u64,
        light: bool,
    ) -> Option<Arc<MemoryJob>> {
        let job = Arc::new(self.job(limit)?);
        if light {
            self.light_checks.insert(id.to_string());
        }
        self.checks
            .insert(id.to_string(), (Arc::clone(&job), limit));
        Some(job)
    }

    /// Whether running check `id` runs a light command now: its job then
    /// keeps its cap instead of a heavy share (a light command after a
    /// heavy one in the same check would get the share left at the heavy
    /// floor, under its peak); the caller resizes the heavy jobs.
    pub(crate) fn set_check_light(&mut self, id: &str, light: bool) {
        let Some((job, cap)) = self.checks.get(id) else {
            return;
        };
        if light {
            if self.light_checks.insert(id.to_string()) {
                set_limit(job, *cap);
            }
        } else {
            self.light_checks.remove(id);
        }
    }

    /// Stop watching check `id`; its first hit, if it had one, with the
    /// check's own cap (0 = none).
    pub(crate) fn forget_check(&mut self, id: &str) -> Option<(LimitHit, u64)> {
        let cap = self.checks.remove(id).map_or(0, |(_, cap)| cap);
        self.light_checks.remove(id);
        self.check_hit_free.remove(id);
        self.check_hits.remove(id).map(|hit| (hit, cap))
    }

    /// Running check `id`'s first hit, with its cap (0 = none) and the
    /// free commit when it was read.
    pub(crate) fn check_hit(&self, id: &str) -> Option<(LimitHit, u64, Option<u64>)> {
        let cap = self.checks.get(id).map_or(0, |(_, cap)| *cap);
        let free = self.check_hit_free.get(id).copied().flatten();
        self.check_hits.get(id).map(|hit| (hit.clone(), cap, free))
    }

    /// Tests: pretend check `id`'s jobs had a hit at `limit` read with
    /// `free` commit free.
    #[cfg(test)]
    pub(crate) fn fake_check_hit(&mut self, id: &str, limit: u64, free: Option<u64>) {
        self.check_hit_free.insert(id.to_string(), free);
        self.check_hits.insert(
            id.to_string(),
            LimitHit {
                key: 0,
                pid: 1,
                image: "node.exe".into(),
                peak_commit: limit,
                limit,
                within: Vec::new(),
            },
        );
    }

    /// Forget check `id`'s hit: its command runs again, and only a new
    /// hit counts.
    pub(crate) fn clear_check_hit(&mut self, id: &str) {
        self.check_hit_free.remove(id);
        self.check_hits.remove(id);
    }

    /// Note that `command` of `workspace` peaked at `peak` bytes.
    pub(crate) fn record_peak(&mut self, workspace: &str, command: &str, peak: u64) {
        let peaks = self
            .peaks
            .entry((workspace.to_string(), command.to_string()))
            .or_default();
        peaks.push(peak);
        if peaks.len() > ESTIMATE_RUNS {
            peaks.remove(0);
        }
    }

    /// The peaks of the last runs of `command` in `workspace`, oldest first.
    pub(crate) fn peaks_of(&self, workspace: &str, command: &str) -> &[u64] {
        self.peaks
            .get(&(workspace.to_string(), command.to_string()))
            .map_or(&[], Vec::as_slice)
    }

    /// A job for a setup command, capped at `limit` bytes; a heavy job
    /// until it is dropped.
    pub(crate) fn setup_job(&mut self, limit: u64) -> Option<Arc<MemoryJob>> {
        let job = Arc::new(self.job(limit)?);
        self.setups.push((Arc::downgrade(&job), limit));
        Some(job)
    }

    /// An empty heavy job for pane job `pane` (see the module doc), made
    /// before the pane's process starts; `None` (logged) when refused: the
    /// pane's whole tree is then in the agent tier.
    pub(crate) fn heavy_job(&mut self, pane: &MemoryJob) -> Option<HeavyJob> {
        self.next_key += 1;
        let key = self.next_key;
        self.watch()?
            .heavy_job(key, 0, pane)
            .inspect_err(|error| {
                tracing::warn!(%error, "no heavy job: the pane's builds share the agent tier")
            })
            .ok()
    }

    pub(crate) fn adopt(
        &mut self,
        agent: &AgentId,
        job: MemoryJob,
        heavy: Option<HeavyJob>,
        worker: bool,
    ) {
        if worker {
            self.workers.insert(agent.0.clone());
        } else {
            self.workers.remove(&agent.0);
        }
        self.jobs.insert(agent.0.clone(), job);
        match heavy {
            Some(heavy) => self.heavy.insert(agent.0.clone(), heavy),
            None => self.heavy.remove(&agent.0),
        };
    }

    /// Put every heavy job at its share of the commit above the heavy
    /// floor ([`heavy_limits`]); `status` `None` (unknown, or a test
    /// daemon without a probe) leaves their caps.
    fn size_heavy_jobs(&mut self, status: Option<&MemoryStatus>, floors: &Floors) {
        self.setups.retain(|(job, _)| job.strong_count() > 0);
        let setups: Vec<(Arc<MemoryJob>, u64)> = self
            .setups
            .iter()
            .filter_map(|(job, cap)| Some((job.upgrade()?, *cap)))
            .collect();
        // Each pane's heavy tier counts as one job here, whatever number
        // of jobs it has; it splits its limit between them.
        let tiers: Vec<&HeavyJob> = self.heavy.values().collect();
        let jobs: Vec<(&MemoryJob, u64)> = self
            .checks
            .iter()
            .filter(|(id, _)| !self.light_checks.contains(*id))
            .map(|(_, (job, cap))| (&**job, *cap))
            .chain(setups.iter().map(|(job, cap)| (&**job, *cap)))
            .collect();
        if tiers.is_empty() && jobs.is_empty() {
            return;
        }
        let used: Vec<u64> = tiers
            .iter()
            .map(|tier| tier.commit().unwrap_or(0))
            .chain(jobs.iter().map(|(job, _)| job.commit().unwrap_or(0)))
            .collect();
        let caps: Vec<u64> = tiers
            .iter()
            .map(|_| 0)
            .chain(jobs.iter().map(|(_, cap)| *cap))
            .collect();
        let limits = heavy_limits(status, floors, &used, &caps);
        let (tier_limits, job_limits) = limits.split_at(tiers.len());
        for (tier, limit) in tiers.iter().zip(tier_limits) {
            if let Err(error) = tier.set_limit(*limit) {
                tracing::warn!(%error, "could not change a pane's heavy limit");
            }
        }
        for ((job, _), limit) in jobs.iter().zip(job_limits) {
            set_limit(job, *limit);
        }
    }

    /// How many heavy jobs commit something now (each pane's heavy tier,
    /// each check's job but `except`'s, each setup command's): a starting
    /// job's limit is its share of the commit above the floor, split with
    /// them ([`heavy_limits`], [`admit_heavy`]).
    pub(crate) fn busy_heavy_jobs(&self, except: &str) -> usize {
        let tiers = self
            .heavy
            .values()
            .filter(|tier| tier.commit().unwrap_or(0) > 0)
            .count();
        let checks = self
            .checks
            .iter()
            .filter(|(id, (job, _))| {
                id.as_str() != except
                    && !self.light_checks.contains(*id)
                    && job.commit().unwrap_or(0) > 0
            })
            .count();
        let setups = self
            .setups
            .iter()
            .filter_map(|(job, _)| job.upgrade())
            .filter(|job| job.commit().unwrap_or(0) > 0)
            .count();
        tiers + checks + setups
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

    /// The heavy tier of a live agent.
    #[cfg(all(test, windows))]
    pub(crate) fn heavy_job_of(&self, agent: &AgentId) -> Option<&HeavyJob> {
        self.heavy.get(&agent.0)
    }

    /// Whether hit `key` is a pane's heavy job's.
    fn heavy_key(&self, key: u64) -> bool {
        self.heavy.values().any(|job| job.key() == key)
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
        let hits = watch.take_hits();
        // What the machine has left as the hits are read ([`env_oom`]).
        let free = if hits.is_empty() {
            None
        } else {
            self.live_status().map(|status| status.commit_free)
        };
        for hit in hits {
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
                } else if let Some((check, _)) = self.checks.iter().find(|(_, (job, _))| holds(job))
                {
                    self.reported.insert((hit.key, hit.pid));
                    if !self.check_hits.contains_key(check) {
                        self.check_hit_free.insert(check.clone(), free);
                        self.check_hits.insert(check.clone(), hit);
                    }
                } else if self.reported.insert((hit.key, hit.pid)) {
                    found.push((None, hit));
                }
                continue;
            }
            let tier = self.heavy.iter().find(|(_, tier)| tier.key() == hit.key);
            if let Some((agent, tier)) = tier {
                if self.reported.insert((hit.key, hit.pid)) {
                    found.push((Some(AgentId(agent.clone())), complete_heavy_hit(hit, tier)));
                }
                continue;
            }
            let pane = self.jobs.iter().find(|(_, job)| job.key() == hit.key);
            let Some((agent, job)) = pane else {
                // A check's: kept for its result, not reported on its own.
                if let Some((check, (job, _))) = self
                    .checks
                    .iter()
                    .find(|(_, (job, _))| job.key() == hit.key)
                {
                    if !self.check_hits.contains_key(check) {
                        self.check_hit_free.insert(check.clone(), free);
                        self.check_hits
                            .insert(check.clone(), complete_hit(hit, job));
                    }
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
        "pane_limit={} worker_limit={} budget={} commit_floor={} agent_reserve={}",
        cap(limits.pane_limit),
        cap(limits.worker_limit),
        cap(limits.budget),
        size(limits.commit_floor),
        size(limits.agent_commit_reserve)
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
        let status = self.memory.machine_status();
        let mut line = summary(&self.memory_limits()?, status);
        if let Some(status) = status {
            let global = self.journal.global_settings()?;
            let headroom = self.commit_headroom(&global, &status);
            line.push_str(&format!(" pagefile_growth={}", size(headroom.growth)));
            if let Some(free) = headroom.disk_free {
                line.push_str(&format!(" pagefile_disk_free={}", size(free)));
            }
        }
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

    /// The caps and floors in effect under the daemon-wide settings (for
    /// snapshots).
    pub(crate) fn memory_limits(&self) -> Result<MemoryLimits, DaemonError> {
        let global = self.journal.global_settings()?;
        let status = self.memory.machine_status();
        let floors = self.memory_floors(&global, status.as_ref());
        // The default budget counts the page file's growth; the panes'
        // default caps follow the commit limit now.
        let budget = limits(&global, machine(self.with_growth(&global, status))).budget;
        let leak = self.token_leak();
        Ok(MemoryLimits {
            commit_floor: floors.daemon,
            agent_commit_reserve: floors.agents,
            budget,
            leaked_tokens: leak.map(|leak| leak.tokens),
            leaked_token_bytes: leak.map(|leak| leak.bytes()),
            token_leak_warn: Some(
                global
                    .token_leak_warn_tokens
                    .unwrap_or(DEFAULT_TOKEN_LEAK_WARN_TOKENS),
            ),
            ..limits(&global, machine(status))
        })
    }

    /// The floors in effect now, for the machine as it is.
    pub(crate) fn current_floors(&self) -> Result<Floors, DaemonError> {
        let global = self.journal.global_settings()?;
        Ok(self.memory_floors(&global, self.memory.machine_status().as_ref()))
    }

    /// The floors `global` gives with the panes live now ([`floors`]).
    fn memory_floors(&self, global: &GlobalSettings, status: Option<&MemoryStatus>) -> Floors {
        floors(global, status, self.memory.jobs.len())
    }

    /// The commit `status` leaves a start ([`crate::pagefile::headroom`]):
    /// free now plus what the page file can still grow, the growth counted
    /// only at or above the hard floor.
    pub(crate) fn commit_headroom(
        &self,
        global: &GlobalSettings,
        status: &MemoryStatus,
    ) -> Headroom {
        let margin = mib(global.pagefile_disk_margin_mb);
        let floors = self.memory_floors(global, Some(status));
        crate::pagefile::headroom(
            status,
            self.memory.growth(status, margin),
            crate::pagefile::hard_floor(&floors),
        )
    }

    /// `status` as the gates see it: its free commit and limit raised by
    /// the counted page file growth ([`Self::commit_headroom`]).
    fn with_growth(
        &self,
        global: &GlobalSettings,
        status: Option<MemoryStatus>,
    ) -> Option<MemoryStatus> {
        status.map(|status| {
            crate::pagefile::extended(&status, &self.commit_headroom(global, &status))
        })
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

    /// The budget job sized to the settings and the machine now
    /// ([`budget_limit_now`]: it leaves the daemon floor free), for a new
    /// process tree, and the heavy jobs sized with it ([`heavy_limits`]).
    /// Trees an earlier daemon left in it take their commit off the cap of
    /// this daemon's.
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
        self.memory.pagefile_margin = mib(global.pagefile_disk_margin_mb);
        let left = self.memory.left_behind_commit();
        let cap = match limits(&global, machine(self.with_growth(&global, status))).budget {
            // Never 0 (none) when they take it all: the floor applies.
            cap if cap > 0 && left > 0 => cap.saturating_sub(mib_up(left)).max(1 << 20),
            cap => cap,
        };
        let live = self.memory.live_status();
        let floors = self.memory_floors(&global, live.as_ref());
        // Counted with the page file's growth, as long as the free commit
        // now holds the hard floor.
        let live = self.with_growth(&global, live);
        let limit = budget_limit_now(
            cap,
            live.as_ref(),
            self.memory.own_budget_used(),
            floors.daemon,
        );
        let budget = self.memory.budget(limit);
        // Lowered under its cap by a gigabyte or more: say what the machine
        // had left.
        if limit < cap && before.is_some_and(|before| before >= limit.saturating_add(1 << 30)) {
            tracing::warn!(
                cap = %size(cap),
                memory = %self.memory.state(),
                "memory budget lowered: little commit left beyond the daemon floor"
            );
        }
        self.memory.size_heavy_jobs(live.as_ref(), &floors);
        Ok(budget)
    }

    /// Size the heavy jobs to the machine again ([`heavy_limits`]): when a
    /// heavy job starts or ends, so its share goes to the others. Never
    /// fails the start or end it follows: an unreadable setting is logged
    /// and the next resize tries again.
    pub(crate) fn resize_heavy_jobs(&mut self) {
        let global = match self.journal.global_settings() {
            Ok(global) => global,
            Err(error) => {
                tracing::warn!(%error, "heavy jobs not resized: settings unreadable");
                return;
            }
        };
        let live = self.memory.live_status();
        let floors = self.memory_floors(&global, live.as_ref());
        let live = self.with_growth(&global, live);
        self.memory.size_heavy_jobs(live.as_ref(), &floors);
    }

    /// Size the budget and the heavy jobs to the machine again, every
    /// [`BUDGET_RESIZE_EVERY`] at most (maintenance thread): the commit
    /// limit and what else uses commit change while trees run.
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

    /// Replace the page files' reading (tests): the gates count the
    /// growth `probe` gives, read at once.
    #[cfg(test)]
    pub(crate) fn set_pagefile_probe(
        &mut self,
        probe: impl Fn() -> Option<Vec<sambl_natives::pagefile::PageFile>> + Send + Sync + 'static,
    ) {
        self.memory.pagefile = crate::pagefile::PagefileCache::with_probe(Arc::new(probe));
    }

    /// Memory a starting worker or check can use: the machine's free
    /// commit plus the page file's growth ([`Self::commit_headroom`]), and
    /// no more than the room left under the budget's cap (the setting,
    /// else the machine's default), and its available RAM; `None` when
    /// unknown.
    fn free_for_worker(&self, global: &GlobalSettings) -> Option<FreeMemory> {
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
                ..FreeMemory::default()
            });
        if set.is_some() || (crate::test_mode::active() && self.memory.status_probe.is_none()) {
            return set;
        }
        let status = self.memory.machine_status()?;
        let headroom = self.commit_headroom(global, &status);
        // The cap, not the job's limit now: that one already keeps the
        // headroom free, and the reserve below must not count twice.
        // Trees an earlier daemon left in the budget count.
        let cap = self.memory_limits().ok().map(|limits| limits.budget);
        let room = cap
            .filter(|cap| *cap > 0 && self.memory.budget.is_some())
            .map(|cap| cap.saturating_sub(self.memory.budget_used()));
        let commit = room.map_or(headroom.total(), |room| room.min(headroom.total()));
        Some(FreeMemory {
            commit,
            ram: status.ram_free,
            growth: commit.saturating_sub(headroom.free_now.min(commit)),
            disk_free: headroom.disk_free,
        })
    }

    /// The reserve a worker's start of `run` keeps free
    /// (`dispatch_memory_reserve_mb`, the plan's else the daemon's), in
    /// bytes; 0 = off.
    fn dispatch_reserve(run: Option<&Run>, global: &GlobalSettings) -> u64 {
        run.and_then(|run| run.settings.dispatch_memory_reserve_mb)
            .or(global.dispatch_memory_reserve_mb)
            .unwrap_or(DEFAULT_DISPATCH_MEMORY_RESERVE_MB)
            .saturating_mul(1 << 20)
    }

    /// What a worker is expected to need (`worker_memory_estimate_mb`,
    /// else 4 GiB and at most a worker's cap), in bytes.
    fn worker_estimate(
        &self,
        run: Option<&Run>,
        global: &GlobalSettings,
    ) -> Result<u64, DaemonError> {
        Ok(match mib(global.worker_memory_estimate_mb) {
            Some(estimate) => estimate,
            None => {
                let cap = match self.pane_memory_limit(run, true)? {
                    0 => machine(self.memory.machine_status()).default_worker_limit,
                    cap => cap,
                };
                cap.min(DEFAULT_WORKER_MEMORY_ESTIMATE_MB << 20)
            }
        })
    }

    /// What `command` (a check's or a setup command, run on this PC for
    /// `run_id`) is expected to need, in bytes, under its memory cap `cap`
    /// (0 = none): `check_memory_estimate_mb` when set, else from the
    /// command's last peaks in its workspace ([`estimate_for`]), else the
    /// default (more for a final verification). `None` with the setting at
    /// 0: it never waits for memory.
    pub(crate) fn command_estimate(
        &self,
        run_id: &RunId,
        command: &str,
        final_verification: bool,
        cap: u64,
    ) -> Result<Option<u64>, DaemonError> {
        self.commands_estimate(run_id, &[command], final_verification, cap)
    }

    /// The largest [`Self::command_estimate`] of `commands` (one settings
    /// and workspace read for all); `None` with the setting at 0, or
    /// without commands.
    pub(crate) fn commands_estimate(
        &self,
        run_id: &RunId,
        commands: &[&str],
        final_verification: bool,
        cap: u64,
    ) -> Result<Option<u64>, DaemonError> {
        let global = self.journal.global_settings()?;
        if let Some(mb) = global.check_memory_estimate_mb {
            return Ok((mb > 0 && !commands.is_empty()).then(|| mb.saturating_mul(1 << 20)));
        }
        let default = if final_verification {
            DEFAULT_FINAL_CHECK_MEMORY_ESTIMATE_MB
        } else {
            DEFAULT_CHECK_MEMORY_ESTIMATE_MB
        } << 20;
        let workspace = self.workspace_of_run(run_id).unwrap_or_default();
        Ok(commands
            .iter()
            .map(|command| {
                let default = kind_default(command).unwrap_or(default);
                estimate_for(self.memory.peaks_of(&workspace, command), default, cap)
            })
            .max())
    }

    /// Whether `command` (run on this PC for `run_id`) is light
    /// ([`LIGHT_COMMAND_PEAK`]): its known peak when recorded, else its
    /// kind ([`kind_default`]; a command of no known kind is heavy). With
    /// what it is expected to commit then: the `check_memory_estimate_mb`
    /// setting is for heavy work and does not raise it; at 0 (never wait)
    /// it is `None`. `None` for a heavy command.
    pub(crate) fn command_light(
        &self,
        run_id: &RunId,
        command: &str,
        cap: u64,
    ) -> Result<Option<Option<u64>>, DaemonError> {
        let workspace = self.workspace_of_run(run_id).unwrap_or_default();
        let peaks = self.memory.peaks_of(&workspace, command);
        let estimate = match (peaks.is_empty(), kind_default(command)) {
            (false, _) => estimate_for(peaks, 0, 0),
            (true, Some(kind)) => kind,
            (true, None) => return Ok(None),
        };
        if estimate > LIGHT_COMMAND_PEAK {
            return Ok(None);
        }
        let never_waits = self.journal.global_settings()?.check_memory_estimate_mb == Some(0);
        Ok(Some(
            (!never_waits).then(|| estimate_for(peaks, estimate, cap)),
        ))
    }

    /// Whether check step `step` is light for its memory gate, why, and
    /// what it is expected to commit then. Marked `[sambl light]`
    /// (`CheckCommand::light`, a test command run here: on a remote step
    /// run here after a fallback the mark does not count), it is light
    /// whatever its kind: its estimate is its known peak's, else at most
    /// [`LIGHT_COMMAND_PEAK`] (its kind's when smaller), so it still waits
    /// for the commit floor plus that; the `check_memory_estimate_mb`
    /// setting does not raise it, at 0 it never waits. Else by its expected
    /// peak ([`Self::command_light`]). `None` for a heavy step: a check
    /// whose every step that runs here is light is light (`Pool::Light`).
    pub(crate) fn step_light(
        &self,
        run_id: &RunId,
        step: &CheckCommand,
        cap: u64,
    ) -> Result<Option<(LightBy, Option<u64>)>, DaemonError> {
        if !step.light || step.remote || step.kind != CheckStepKind::Test {
            return Ok(self
                .command_light(run_id, &step.command, cap)?
                .map(|estimate| (LightBy::Peak, estimate)));
        }
        let workspace = self.workspace_of_run(run_id).unwrap_or_default();
        let peaks = self.memory.peaks_of(&workspace, &step.command);
        let default = kind_default(&step.command)
            .map_or(LIGHT_COMMAND_PEAK, |kind| kind.min(LIGHT_COMMAND_PEAK));
        let never_waits = self.journal.global_settings()?.check_memory_estimate_mb == Some(0);
        Ok(Some((
            LightBy::Mark,
            (!never_waits).then(|| estimate_for(peaks, default, cap)),
        )))
    }

    /// Note the peak commit of `command` run for `run_id` (a check step's
    /// or a setup command's), for its next estimate.
    pub(crate) fn record_command_peak(&mut self, run_id: &RunId, command: &str, peak: u64) {
        let workspace = self.workspace_of_run(run_id).unwrap_or_default();
        self.memory.record_peak(&workspace, command, peak);
    }

    /// The free memory a start sees and the floors in effect.
    fn admission_inputs(&self, global: &GlobalSettings) -> (Option<FreeMemory>, Floors) {
        let floors = self.memory_floors(global, self.memory.machine_status().as_ref());
        (self.free_for_worker(global), floors)
    }

    /// Record `key` held for memory with `reason` (logged once, with the
    /// machine's memory, until it starts), for the `memory-wait` brief.
    /// Short now: once it fits again it starts after `settle` (a new hold's;
    /// one already held keeps its own).
    fn hold(&mut self, key: &str, run_id: &RunId, what: &str, reason: &str, settle: Duration) {
        let now = self.checks.awake.now_ms();
        match self.memory.held.get_mut(key) {
            Some(held) => {
                held.seen = now;
                held.reason = reason.to_string();
                held.fits_since = None;
            }
            None => {
                tracing::warn!(
                    start = key,
                    reason,
                    memory = %self.memory.state(),
                    "start held for memory"
                );
                self.memory.held.insert(
                    key.to_string(),
                    Held {
                        what: what.to_string(),
                        run_id: run_id.clone(),
                        reason: reason.to_string(),
                        since: now,
                        seen: now,
                        fits_since: None,
                        settle: settle.as_millis() as u64,
                    },
                );
            }
        }
    }

    /// Why `run`'s next worker may not start yet ([`admit`]): the free
    /// commit (see [`Self::free_for_worker`]) is below the dispatch reserve
    /// (`dispatch_memory_reserve_mb`, the plan's else the daemon's; at
    /// least the heavy floor) plus what a worker is expected to need
    /// (`worker_memory_estimate_mb`, else 4 GiB and at most a worker's
    /// cap), or the available RAM below half that floor. `None` with a
    /// reserve of 0, memory unknown, or nothing of Sambl's running that
    /// could free any while at least 1 GiB is free above the floor. The
    /// stage starts by itself once there is room (`retry_memory_waits`).
    pub(crate) fn memory_wait_reason(&mut self, run: &Run) -> Result<Option<String>, DaemonError> {
        let key = run.id.0.clone();
        let global = self.journal.global_settings()?;
        let reserve = Self::dispatch_reserve(Some(run), &global);
        if reserve == 0 {
            self.memory.held.remove(&key);
            return Ok(None);
        }
        let estimate = self.worker_estimate(Some(run), &global)?;
        let (free, floors) = self.admission_inputs(&global);
        let (floor, name) = if reserve >= floors.heavy() {
            (reserve, "reserve")
        } else {
            (floors.heavy(), "heavy floor")
        };
        let mut admission = admit(free, floor, estimate, true);
        if matches!(admission, Admission::Wait { .. }) {
            let running = self.checks.running_any()
                || self
                    .journal
                    .active_attempts()?
                    .iter()
                    .any(|attempt| attempt.agent_id.is_some());
            admission = admit(free, floor, estimate, running);
        }
        match admission {
            Admission::Start => {
                self.memory.held.remove(&key);
                Ok(None)
            }
            Admission::StartAnyway { free, needed } => {
                tracing::warn!(
                    free = free.commit,
                    ram = free.ram,
                    needed,
                    run = %run.id.0,
                    memory = %self.memory.state(),
                    "little memory free, but no worker or check of Sambl runs: starting the worker anyway"
                );
                self.memory.held.remove(&key);
                Ok(None)
            }
            Admission::Wait { free, needed, ram } => {
                let short = shortfall(free, needed, ram, floor, name, estimate, "a worker", 0);
                let wait = format!("{MEMORY_WAIT}, {short}");
                let what = format!("the next stage of plan {} (a worker)", plan_name(run));
                self.hold(&key, &run.id, &what, &wait, Duration::ZERO);
                Ok(Some(wait))
            }
        }
    }

    /// Why a check about to run its commands on this PC, or a worker's
    /// setup command, may not start yet (`key` names it): with `estimate`
    /// (`None`: it never waits) the free commit is short of the heavy floor
    /// plus its estimate, once for it and once for each busy heavy job
    /// ([`admit_heavy`]: its job never starts with a limit under its
    /// estimate), "waiting: memory, …". Only short RAM starts anyway, when
    /// nothing of Sambl that could free memory runs (no check on this PC,
    /// no setup command, and no worker but `attempt_id`'s that is not
    /// itself waiting for a check). Once held, it starts only after it kept
    /// fitting for its settle time ([`MEMORY_SETTLE`], longer before a
    /// memory retry: [`Self::hold_memory_retry`]).
    pub(crate) fn start_memory_hold(
        &mut self,
        key: &str,
        run_id: &RunId,
        attempt_id: Option<&str>,
        what: &str,
        estimate: Option<u64>,
    ) -> Result<Option<String>, DaemonError> {
        self.memory_hold(key, run_id, attempt_id, what, estimate, false)
    }

    /// [`Self::start_memory_hold`] for a light check or command
    /// ([`LIGHT_COMMAND_PEAK`], [`Self::command_light`]): it waits only for
    /// the commit floor (`commit_floor_mb`, not the heavy floor above it)
    /// plus its small estimate, shares nothing with the heavy jobs, and
    /// settles the same way.
    pub(crate) fn start_light_memory_hold(
        &mut self,
        key: &str,
        run_id: &RunId,
        attempt_id: Option<&str>,
        what: &str,
        estimate: Option<u64>,
    ) -> Result<Option<String>, DaemonError> {
        self.memory_hold(key, run_id, attempt_id, what, estimate, true)
    }

    fn memory_hold(
        &mut self,
        key: &str,
        run_id: &RunId,
        attempt_id: Option<&str>,
        what: &str,
        estimate: Option<u64>,
        light: bool,
    ) -> Result<Option<String>, DaemonError> {
        let Some(estimate) = estimate else {
            self.memory.held.remove(key);
            return Ok(None);
        };
        let global = self.journal.global_settings()?;
        let (free, floors) = self.admission_inputs(&global);
        let (floor, name, busy) = if light {
            (floors.daemon, "commit floor", 0)
        } else {
            (
                floors.heavy(),
                "heavy floor",
                self.memory.busy_heavy_jobs(key),
            )
        };
        let mut admission = admit_heavy(free, floor, estimate, true, busy);
        if matches!(admission, Admission::Wait { ram: true, .. }) {
            let could_free = self.checks.running_any()
                || self.setups_running()
                || self.journal.active_attempts()?.iter().any(|attempt| {
                    Some(attempt.id.as_str()) != attempt_id
                        && attempt
                            .agent_id
                            .as_ref()
                            .is_some_and(|agent| !self.checks.busy_agent(&agent.0))
                });
            admission = admit_heavy(free, floor, estimate, could_free, busy);
        }
        let fits = match admission {
            Admission::Start => None,
            Admission::StartAnyway { free, needed } => {
                tracing::warn!(
                    start = key,
                    free = free.commit,
                    ram = free.ram,
                    needed,
                    memory = %self.memory.state(),
                    "little RAM free, but nothing of Sambl runs that could free any: starting anyway"
                );
                Some((free, needed))
            }
            Admission::Wait { free, needed, ram } => {
                let short = shortfall(free, needed, ram, floor, name, estimate, what, busy);
                let wait =
                    format!("{START_MEMORY_WAIT}, {short}; it starts by itself once that is free");
                let plan = self
                    .run_by_id(run_id)
                    .map_or_else(|| run_id.0.clone(), |run| plan_name(&run));
                let settle = self.memory_settle();
                self.hold(
                    key,
                    run_id,
                    &format!("{key} ({what}) of plan {plan}"),
                    &wait,
                    settle,
                );
                return Ok(Some(wait));
            }
        };
        // It fits. Held before: only once it kept fitting for its settle time.
        let now = self.checks.awake.now_ms();
        let Some(held) = self.memory.held.get_mut(key) else {
            return Ok(None);
        };
        held.seen = now;
        let since = *held.fits_since.get_or_insert(now);
        let fitting = now.saturating_sub(since);
        if fitting >= held.settle {
            self.memory.held.remove(key);
            return Ok(None);
        }
        let (free, needed) = match (fits, free) {
            (Some(fits), _) => fits,
            (None, Some(free)) => (
                free,
                floor.saturating_add(estimate.saturating_mul(busy as u64 + 1)),
            ),
            (None, None) => return Ok(None),
        };
        let wait = format!(
            "{START_MEMORY_WAIT}, {}; free for {} s of the {} s it must stay free before it starts",
            need_text(free, needed, floor, name, estimate, what, busy),
            fitting / 1000,
            held.settle.div_ceil(1000)
        );
        held.reason = wait.clone();
        Ok(Some(wait))
    }

    /// The settle time of a new hold ([`MEMORY_SETTLE`]; tests set it).
    pub(crate) fn memory_settle(&self) -> Duration {
        self.memory.settle.unwrap_or(MEMORY_SETTLE)
    }

    /// Hold check `key` before memory retry `retry` of its command (the
    /// command was refused memory through the machine's fault): it starts
    /// again only after the free commit covered the heavy floor plus its
    /// raised estimate for [`retry_settle`], however free it looks now.
    pub(crate) fn hold_memory_retry(
        &mut self,
        key: &str,
        run_id: &RunId,
        retry: u32,
        reason: &str,
    ) {
        let now = self.checks.awake.now_ms();
        let settle = retry_settle(self.memory_settle(), retry).as_millis() as u64;
        let plan = self
            .run_by_id(run_id)
            .map_or_else(|| run_id.0.clone(), |run| plan_name(&run));
        tracing::warn!(
            start = key,
            reason,
            settle_ms = settle,
            memory = %self.memory.state(),
            "check held for memory before a retry"
        );
        self.memory.held.insert(
            key.to_string(),
            Held {
                what: format!("{key} (a check) of plan {plan}"),
                run_id: run_id.clone(),
                reason: reason.to_string(),
                since: now,
                seen: now,
                fits_since: None,
                settle,
            },
        );
    }

    /// Forget a held start that ended without starting (a cancelled check).
    pub(crate) fn forget_memory_hold(&mut self, key: &str) {
        self.memory.held.remove(key);
    }

    /// Why the queued wake of `pane` may not start yet ([`wake_allowed`]),
    /// with `waking` agents still starting and `queued` wakes in the queue
    /// (this one included): "waiting: memory, 1.2 GiB free, 2.3 GiB needed
    /// (1.5 GiB daemon floor + 768 MiB for an agent start)". Held under
    /// [`WAKE_HOLD`] (logged once, listed by the `memory-wait` brief) until
    /// it fits. `None`: it may start.
    pub(crate) fn wake_memory_wait(
        &mut self,
        pane: &sambl_wire::Pane,
        waking: usize,
        queued: usize,
    ) -> Option<String> {
        let global = match self.journal.global_settings() {
            Ok(global) => global,
            Err(error) => {
                tracing::warn!(%error, "wake not held for memory: settings unreadable");
                return None;
            }
        };
        // Wakes keep to the commit free now: the page file's growth is for
        // heavy work, not for the daemon floor agents use commit down to.
        let (free, floors) = self.admission_inputs(&global);
        let free = free.map(FreeMemory::now);
        if wake_allowed(free, &floors, AGENT_START_COMMIT, waking) {
            self.memory.held.remove(WAKE_HOLD);
            return None;
        }
        let free = free?;
        let starts = AGENT_START_COMMIT.saturating_mul(waking as u64 + 1);
        let wait = format!(
            "{START_MEMORY_WAIT}, {} free, {} needed ({} daemon floor + {} for {}); it starts by itself once that is free",
            size(free.commit),
            size(wake_needed(&floors, AGENT_START_COMMIT, waking)),
            size(floors.daemon),
            size(starts),
            if waking == 0 {
                "an agent start".to_string()
            } else {
                format!("{} agent starts", waking + 1)
            },
        );
        let name = match pane.title.trim() {
            "" => pane.id.0.clone(),
            title => format!("{title} ({})", pane.id.0),
        };
        let what = match queued {
            0 | 1 => format!("the wake of pane {name}"),
            n => format!("the wake of pane {name} and {} more", n - 1),
        };
        self.hold(WAKE_HOLD, &pane.run_id, &what, &wait, Duration::ZERO);
        Some(wait)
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
        let failures = self
            .memory
            .watch
            .as_ref()
            .map(MemoryWatch::take_heavy_failures)
            .unwrap_or_default();
        for (key, error) in failures {
            let agent = self
                .memory
                .jobs
                .iter()
                .find(|(_, job)| job.key() == key)
                .map(|(agent, _)| agent.as_str())
                .unwrap_or("?");
            tracing::warn!(
                agent,
                %error,
                "a heavy process of this pane could not move into its heavy job: it runs in the agent tier (logged once per pane)"
            );
        }
        let now = self.now();
        let notified: Vec<String> = self
            .memory
            .notified
            .iter()
            .filter(|(_, at)| {
                Duration::from_millis(self.elapsed_since(now, **at)) >= MEMORY_NOTICE_EVERY
            })
            .map(|(pane, _)| pane.clone())
            .collect();
        for pane in notified {
            self.memory.notified.remove(&pane);
        }
        let ptys = &self.ptys;
        self.memory.jobs.retain(|agent, _| ptys.contains_key(agent));
        self.memory
            .heavy
            .retain(|agent, _| ptys.contains_key(agent));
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
        // Heavy work refused at the heavy floor: the machine is short, not
        // the command too big.
        let heavy = self.memory.heavy_key(hit.key);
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
        } else if heavy {
            format!(
                "the {} limit on heavy work of {owner}: the machine is near its commit floor",
                size(hit.limit)
            )
        } else {
            format!("the {} memory limit of {owner}", size(hit.limit))
        };
        // One notice per pane every `MEMORY_NOTICE_EVERY`, none to an agent
        // that is gone or about to be: the item still records the hit.
        let pane = match self.ring_panes.get(&agent_id.0) {
            Some(pane) => pane.0.clone(),
            None => self
                .journal
                .agent_pane(agent_id)?
                .map_or_else(|| agent_id.0.clone(), |pane| pane.0),
        };
        let now = self.now();
        let live = self.live_pty(agent_id).is_some();
        let since_last = self
            .memory
            .notified
            .get(&pane)
            .map(|at| Duration::from_millis(self.elapsed_since(now, *at)));
        let notify = memory_notice_due(live, since_last);
        let told = if !live {
            "its agent is no longer running, so it was not told"
        } else if !notify {
            "its agent was told about a hit less than 10 minutes ago"
        } else if heavy {
            "the agent was told to run it later through `sambl check run`"
        } else {
            "the agent was told to run a narrower command"
        };
        let label = format!(
            "{image} (pid {}) hit {which} (peak commit {}). Windows refused the allocation; {told}.",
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
        if !notify {
            return Ok(seqs);
        }
        self.memory.notified.insert(pane, now);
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
            subject: if heavy {
                "Heavy work hit the machine's commit floor".into()
            } else {
                "A command exceeded the memory limit".into()
            },
            body: if heavy {
                format!(
                    "A heavy process you started ({process}: builds, test runners and node count as heavy) was refused memory at {} (peak {}): the machine is near its commit floor, and heavy work stops there so agents and the Sambl daemon keep running. That command probably failed or crashed with an out-of-memory error. Do not rerun it in your shell now: run it through `sambl check run --commands '<command>'`, which waits until memory is free, or later.",
                    size(hit.limit),
                    size(hit.peak_commit),
                )
            } else {
                format!(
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
                )
            },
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

    fn free(commit_mib: u64, ram_mib: u64) -> Option<FreeMemory> {
        Some(FreeMemory {
            commit: commit_mib << 20,
            ram: ram_mib << 20,
            ..Default::default()
        })
    }

    #[test]
    fn queued_wakes_need_the_daemon_floor_plus_a_start_for_each_agent_starting() {
        let floors = Floors {
            daemon: 1536 << 20,
            agents: 2048 << 20,
        };
        let start = AGENT_START_COMMIT;
        // 1.5 GiB floor + 768 MiB: 2304 MiB, the agent reserve not counted.
        assert!(wake_allowed(free(2304, 0), &floors, start, 0));
        assert!(!wake_allowed(free(2303, 8192), &floors, start, 0));
        // One already starting: room for both.
        assert!(!wake_allowed(free(2304, 8192), &floors, start, 1));
        assert!(wake_allowed(free(3072, 0), &floors, start, 1));
        // Unknown memory never holds a wake, nor floors at 0 with room.
        assert!(wake_allowed(None, &floors, start, 5));
        let none = Floors {
            daemon: 0,
            agents: 0,
        };
        assert!(wake_allowed(free(768, 0), &none, start, 0));
        assert!(!wake_allowed(free(767, 0), &none, start, 0));
    }

    #[test]
    fn memory_notices_go_to_live_agents_at_most_every_ten_minutes() {
        let minute = Duration::from_secs(60);
        assert!(memory_notice_due(true, None));
        assert!(!memory_notice_due(false, None), "never to a dead agent");
        assert!(!memory_notice_due(true, Some(9 * minute)));
        assert!(memory_notice_due(true, Some(10 * minute)));
        assert!(!memory_notice_due(false, Some(60 * minute)));
    }

    #[test]
    fn heavy_work_starts_above_its_floor_and_waits_below_it() {
        let gib = 1u64 << 30;
        let floor = 2 * gib;
        // Unknown memory: it starts.
        assert_eq!(admit(None, floor, 4 * gib, true), Admission::Start);
        // Exactly floor + estimate free: it starts; a MiB less: it waits.
        assert_eq!(
            admit(free(6144, 8192), floor, 4 * gib, true),
            Admission::Start
        );
        assert_eq!(
            admit(free(6143, 8192), floor, 4 * gib, true),
            Admission::Wait {
                free: free(6143, 8192).unwrap(),
                needed: 6 * gib,
                ram: false
            }
        );
        // Commit enough, RAM below half the floor: it waits for RAM.
        assert!(matches!(
            admit(free(10240, 1023), floor, 4 * gib, true),
            Admission::Wait { ram: true, .. }
        ));
        // Nothing could free memory: it starts anyway only with 1 GiB (or
        // its estimate, when smaller) free above the floor.
        assert!(matches!(
            admit(free(3072, 8192), floor, 4 * gib, false),
            Admission::StartAnyway { .. }
        ));
        assert!(matches!(
            admit(free(3071, 8192), floor, 4 * gib, false),
            Admission::Wait { .. }
        ));
        assert!(matches!(
            admit(free(2048 + 512, 8192), floor, gib / 2, false),
            Admission::Start
        ));
        assert!(matches!(
            admit(free(2048 + 300, 8192), floor, gib / 2, false),
            Admission::Wait { .. }
        ));
        // At or below the floor nothing starts anyway.
        assert!(matches!(
            admit(free(1024, 8192), floor, 4 * gib, false),
            Admission::Wait { .. }
        ));
        // Without floors, an estimate below the free commit starts.
        assert_eq!(admit(free(5000, 8192), 0, 4 * gib, true), Admission::Start);
    }

    #[test]
    fn estimates_follow_the_last_five_peaks() {
        let mib = 1u64 << 20;
        let gib = 1u64 << 30;
        // No history: the default, never above the cap.
        assert_eq!(estimate_for(&[], 2 * gib, 0), 2 * gib);
        assert_eq!(estimate_for(&[], 4 * gib, 3 * gib), 3 * gib);
        // The largest of the last five, times 1.25, rounded up to a MiB.
        assert_eq!(estimate_for(&[gib, 2 * gib, gib], 4 * gib, 0), 2560 * mib);
        assert_eq!(
            estimate_for(&[8 * gib, gib, gib, gib, gib, gib], 4 * gib, 0),
            1280 * mib,
            "only the last five count"
        );
        // At least 256 MiB, at most the cap.
        assert_eq!(estimate_for(&[10 * mib], 4 * gib, 0), 256 * mib);
        assert_eq!(estimate_for(&[8 * gib], 4 * gib, 6 * gib), 6 * gib);
    }

    #[test]
    fn the_wait_brief_comes_once_after_its_period() {
        let minutes = |m: u64| Duration::from_secs(m * 60);
        assert!(!wait_brief_due(minutes(44), minutes(45), false));
        assert!(wait_brief_due(minutes(45), minutes(45), false));
        assert!(!wait_brief_due(minutes(90), minutes(45), true));
        // 0 = never.
        assert!(!wait_brief_due(minutes(600), Duration::ZERO, false));
    }

    #[test]
    fn only_the_machines_out_of_memory_counts_for_the_environment() {
        let gib = 1u64 << 30;
        let floors = Floors {
            daemon: 1536 << 20,
            agents: 512 << 20,
        };
        let hit = |limit: u64| LimitHit {
            key: 1,
            pid: 7,
            image: "node.exe".into(),
            peak_commit: limit,
            limit,
            within: Vec::new(),
        };
        // No hit: the code failed.
        assert!(!env_oom(None, 8 * gib, Some(0), &floors));
        // At its own cap with plenty free: the code's fault.
        assert!(!env_oom(
            Some(&hit(8 * gib)),
            8 * gib,
            Some(10 * gib),
            &floors
        ));
        assert!(!env_oom(Some(&hit(8 * gib)), 8 * gib, None, &floors));
        // Free commit under the heavy floor when the hit was read.
        assert!(env_oom(Some(&hit(8 * gib)), 8 * gib, Some(gib), &floors));
        // A limit lowered below its cap for the floor.
        assert!(env_oom(
            Some(&hit(3 * gib)),
            8 * gib,
            Some(10 * gib),
            &floors
        ));
        // No cap: only the floor or the budget could refuse it.
        assert!(env_oom(Some(&hit(3 * gib)), 0, None, &floors));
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
    fn floors_follow_the_settings_else_the_panes_and_the_machine() {
        let mib = 1u64 << 20;
        let gib = 1u64 << 30;
        let auto = GlobalSettings::default();
        let machine = status(37, 3);
        // 1.5 GiB for the daemon; 512 MiB + 128 MiB a pane for the agents,
        // at most 2 GiB: 1.75 GiB with 10 panes, so heavy work stops at
        // 3.25 GiB free.
        let ten = floors(&auto, Some(&machine), 10);
        assert_eq!((ten.daemon, ten.agents), (1536 * mib, 1792 * mib));
        assert_eq!(ten.heavy(), 3 * gib + gib / 4);
        assert_eq!(floors(&auto, Some(&machine), 0).agents, 512 * mib);
        assert_eq!(floors(&auto, Some(&machine), 40).agents, 2 * gib);
        // Unknown memory: the same automatic values.
        assert_eq!(floors(&auto, None, 10), ten);
        // A small machine keeps room for work: each at most a sixteenth.
        let small = floors(&auto, Some(&status(8, 3)), 10);
        assert_eq!((small.daemon, small.agents), (512 * mib, 512 * mib));
        // Settings win, unbounded; 0 = none.
        let set = GlobalSettings {
            commit_floor_mb: Some(3072),
            agent_commit_reserve_mb: Some(0),
            ..GlobalSettings::default()
        };
        let set = floors(&set, Some(&status(8, 3)), 10);
        assert_eq!((set.daemon, set.agents), (3 * gib, 0));
        // The dispatch reserve is a setting of its own now.
        let reserve = GlobalSettings {
            dispatch_memory_reserve_mb: Some(1024),
            ..GlobalSettings::default()
        };
        assert_eq!(floors(&reserve, Some(&machine), 10), ten);
    }

    #[test]
    fn heavy_jobs_split_the_commit_above_the_heavy_floor() {
        let mib = 1u64 << 20;
        let gib = 1u64 << 30;
        let floors = Floors {
            daemon: 1536 * mib,
            agents: 1792 * mib,
        };
        // 7.25 GiB free: 4 GiB above the heavy floor. Two busy jobs (a
        // check at 3 GiB, a pane's cargo at 1 GiB) keep theirs and get a
        // third each; the idle panes share the last third.
        let free = Some(MemoryStatus {
            commit_free: 7 * gib + gib / 4,
            ..status(37, 0)
        });
        let third = whole_mib(4 * gib / 3);
        assert_eq!(
            heavy_limits(
                free.as_ref(),
                &floors,
                &[3 * gib, 0, gib, 0],
                &[10 * gib, 0, 0, 0]
            ),
            vec![3 * gib + third, third, whole_mib(gib + 4 * gib / 3), third]
        );
        // A job's own cap still bounds it.
        assert_eq!(
            heavy_limits(free.as_ref(), &floors, &[3 * gib], &[4 * gib]),
            vec![4 * gib]
        );
        // One job alone takes everything above the floor.
        assert_eq!(
            heavy_limits(free.as_ref(), &floors, &[gib], &[0]),
            vec![5 * gib]
        );
        // Nothing above the floor: each keeps what it commits (rounded up
        // to a MiB), and never less than 64 MiB.
        let short = Some(MemoryStatus {
            commit_free: 2 * gib,
            ..status(37, 0)
        });
        assert_eq!(
            heavy_limits(short.as_ref(), &floors, &[gib + 12345, 0], &[0, 0]),
            vec![gib + mib, 64 * mib]
        );
        // Unknown memory, or no floors at all: the caps, as before.
        assert_eq!(
            heavy_limits(None, &floors, &[gib, 0], &[8 * gib, 0]),
            vec![8 * gib, 0]
        );
        let none = Floors {
            daemon: 0,
            agents: 0,
        };
        assert_eq!(
            heavy_limits(short.as_ref(), &none, &[gib, 0], &[8 * gib, 0]),
            vec![8 * gib, 0]
        );
        assert!(heavy_limits(short.as_ref(), &floors, &[], &[]).is_empty());
    }

    #[test]
    fn the_budget_leaves_the_daemon_floor_free_whatever_the_reserve() {
        let gib = 1u64 << 30;
        let mut daemon = Daemon::in_memory().unwrap();
        daemon.set_memory_status_probe(|| Some(status(37, 10)));
        daemon
            .execute(sambl_wire::Command::SettingsSet {
                settings: GlobalSettings {
                    // The 12-04 machine: a reserve of 1024 was also the
                    // daemon's only headroom.
                    dispatch_memory_reserve_mb: Some(1024),
                    ..GlobalSettings::default()
                },
            })
            .unwrap();
        daemon.memory_budget().unwrap();
        let limit = |daemon: &Daemon| {
            daemon
                .memory
                .budget_job()
                .map(|job| job.memory().unwrap().limit)
        };
        assert_eq!(limit(&daemon), Some(8 * gib + gib / 2));
        // A floor of 0: only the cap, as before 2026-11-30.
        daemon
            .execute(sambl_wire::Command::SettingsSet {
                settings: GlobalSettings {
                    commit_floor_mb: Some(0),
                    memory_budget_mb: Some(20 * 1024),
                    ..GlobalSettings::default()
                },
            })
            .unwrap();
        daemon.memory_budget().unwrap();
        assert_eq!(limit(&daemon), Some(10 * gib));
        let summary = daemon.memory_summary().unwrap();
        assert!(
            summary.contains(" commit_floor=0 MiB agent_reserve=512 MiB"),
            "{summary}"
        );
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
        // Three quarters of 40 GiB, under 30 GiB free less the 1.5 GiB
        // daemon floor.
        assert_eq!(budget(&mut daemon), Some(28 * gib + gib / 2));
        assert_eq!(daemon.memory_limits().unwrap().budget, 30 * gib);
        assert_eq!(daemon.memory_limits().unwrap().commit_floor, 1536 << 20);
        limit.store(30, Ordering::SeqCst);
        free.store(8, Ordering::SeqCst);
        assert_eq!(budget(&mut daemon), Some(6 * gib + gib / 2));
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
            Some(2 * gib + gib / 2)
        );
        // A higher floor keeps more free; the dispatch reserve no longer
        // does (it only holds starts back).
        daemon
            .execute(sambl_wire::Command::SettingsSet {
                settings: GlobalSettings {
                    dispatch_memory_reserve_mb: Some(512),
                    commit_floor_mb: Some(3072),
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

    #[test]
    fn a_check_command_never_starts_under_its_expected_peak() {
        let gib = 1u64 << 30;
        let floor = 3584 << 20;
        let estimate = 4300 << 20;
        // check-405578 (2026-12-06): 4.5 GiB free, 7.7 GiB needed, nothing
        // else of Sambl running. It used to start anyway with a 777 MiB
        // limit; now it waits, whatever runs.
        for could_free in [true, false] {
            assert_eq!(
                admit_heavy(free(4608, 8192), floor, estimate, could_free, 0),
                Admission::Wait {
                    free: free(4608, 8192).unwrap(),
                    needed: floor + estimate,
                    ram: false
                }
            );
        }
        // Floor plus estimate free, no other heavy job busy: it starts.
        assert_eq!(
            admit_heavy(free(7884, 8192), floor, estimate, true, 0),
            Admission::Start
        );
        // One busy heavy job splits the commit above the floor: its start
        // limit (half) is under its estimate, so it waits for the floor
        // plus the estimate twice.
        assert_eq!(
            admit_heavy(free(7884, 8192), floor, estimate, true, 1),
            Admission::Wait {
                free: free(7884, 8192).unwrap(),
                needed: floor + 2 * estimate,
                ram: false
            }
        );
        let fits = admit_heavy(free(3584 + 8600, 8192), floor, estimate, true, 1);
        assert_eq!(fits, Admission::Start);
        // The limit it starts with is at least its estimate.
        let limits = heavy_limits(
            Some(&MemoryStatus {
                total_ram: 14 * gib,
                commit_limit: 40 * gib,
                commit_free: (3584 + 8600) << 20,
                ram_free: 8 * gib,
            }),
            &Floors {
                daemon: 1536 << 20,
                agents: 2048 << 20,
            },
            &[2 * gib, 0],
            &[0, 0],
        );
        assert!(limits[1] >= estimate, "{} < {estimate}", limits[1]);
        // Only short RAM starts anyway, with nothing that could free any.
        assert!(matches!(
            admit_heavy(free(10240, 1000), floor, estimate, false, 0),
            Admission::StartAnyway { .. }
        ));
        assert!(matches!(
            admit_heavy(free(10240, 1000), floor, estimate, true, 0),
            Admission::Wait { ram: true, .. }
        ));
        // Unknown memory: it starts.
        assert_eq!(
            admit_heavy(None, floor, estimate, true, 3),
            Admission::Start
        );
    }

    #[test]
    fn a_command_with_no_history_gets_its_kinds_peak() {
        let gib = 1u64 << 30;
        for command in [
            "cargo check --workspace --all-targets --exclude app-a",
            "cargo test -p api --lib -j 2 -- deliver::",
            "cargo +nightly clippy --workspace",
            "cd web && cargo build -j 2",
            "C:\\tools\\cargo.exe test",
        ] {
            assert_eq!(kind_default(command), Some(CARGO_COMMAND_PEAK), "{command}");
        }
        assert_eq!(kind_default("cargo fmt --all -- --check"), Some(512 << 20));
        assert_eq!(kind_default("pnpm --filter web build"), Some(2 * gib));
        // A plain node script or node test is light, an e2e or verify
        // script is not.
        for command in [
            "node --test scripts/x.test.mjs",
            "node scripts/public-export/export.mjs --dry-run --source HEAD",
        ] {
            assert_eq!(kind_default(command), Some(NODE_SCRIPT_PEAK), "{command}");
        }
        for command in [
            "cd web && node scripts/verify-home-cards.mjs",
            "node apps/web/scripts/run-e2e.mjs",
        ] {
            assert_eq!(kind_default(command), Some(2 * gib), "{command}");
        }
        const {
            assert!(NODE_SCRIPT_PEAK <= LIGHT_COMMAND_PEAK);
            assert!(SMALL_COMMAND_PEAK <= LIGHT_COMMAND_PEAK);
            assert!(CARGO_COMMAND_PEAK > LIGHT_COMMAND_PEAK);
        }
        // The heaviest part of a chained command.
        assert_eq!(
            kind_default("cargo fmt --all -- --check && cargo test -p api"),
            Some(CARGO_COMMAND_PEAK)
        );
        assert_eq!(kind_default("echo hello"), None);
        assert_eq!(kind_default("git diff --exit-code"), None);
    }

    #[test]
    fn retries_back_off_and_need_more_than_the_limit_they_were_refused_at() {
        let secs = Duration::from_secs;
        assert_eq!(retry_settle(secs(20), 1), secs(20));
        assert_eq!(retry_settle(secs(20), 2), secs(40));
        assert_eq!(retry_settle(secs(20), 3), secs(80));
        // check-405574: rustc refused at a 1.35 GiB limit.
        let limit = 1_448_083_456;
        let at_least = retry_estimate(limit);
        assert!(at_least > limit + limit / 5, "{at_least}");
        assert_eq!(at_least % (1 << 20), 0, "whole MiB");
    }

    #[test]
    fn an_environment_failure_names_the_process_the_limit_and_what_was_free() {
        let floors = Floors {
            daemon: 1536 << 20,
            agents: 2048 << 20,
        };
        let hit = LimitHit {
            key: 1,
            pid: 19780,
            image: "rustc.exe".into(),
            peak_commit: 688 << 20,
            limit: 777 << 20,
            within: Vec::new(),
        };
        assert_eq!(
            env_failure(&hit, Some(4_900 << 20), &floors, 2),
            "not enough memory on this PC (the machine's, not the code's): `rustc.exe` was refused memory at its 777 MiB limit (peak commit 688 MiB) with 4.8 GiB commit free; heavy work keeps 3.5 GiB free; it ran 2 times, after waiting for free memory before each retry"
        );
        assert_eq!(
            need_text(
                FreeMemory {
                    commit: 5 << 30,
                    ..FreeMemory::default()
                },
                7 << 30,
                3 << 30,
                "heavy floor",
                2 << 30,
                "a check command",
                1
            ),
            "5.0 GiB free, 7.0 GiB needed (3.0 GiB heavy floor + 2.0 GiB for a check command each for it and 1 busy heavy job)"
        );
        // With the page file's growth counted: both, and the disk.
        assert_eq!(
            need_text(
                FreeMemory {
                    commit: 28 << 30,
                    ram: 4 << 30,
                    growth: 26 << 30,
                    disk_free: Some(36 << 30),
                },
                7 << 30,
                3 << 30,
                "heavy floor",
                2 << 30,
                "a check command",
                0
            ),
            "2.0 GiB free now, 26.0 GiB more as the pagefile grows (disk 36.0 GiB free), 7.0 GiB needed (3.0 GiB heavy floor + 2.0 GiB for a check command)"
        );
    }

    /// A daemon whose checks see `free` MiB of commit (8 GiB RAM) and whose
    /// awake clock is `clock` ms; the heavy floor is 2 GiB (1.5 GiB for the
    /// daemon, 512 MiB for agents).
    fn held_daemon(
        name: &str,
        free: &Arc<std::sync::atomic::AtomicU64>,
        clock: &Arc<std::sync::atomic::AtomicU64>,
    ) -> (crate::checks_tests::Dir, Daemon, sambl_wire::Run) {
        use std::sync::atomic::Ordering;
        let dir = crate::checks_tests::Dir::new(name);
        let root = dir.0.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
        let mut settings = daemon.journal.global_settings().unwrap();
        settings.commit_floor_mb = Some(1536);
        settings.agent_commit_reserve_mb = Some(512);
        daemon
            .execute(sambl_wire::Command::SettingsSet { settings })
            .unwrap();
        let run =
            crate::checks_tests::plan(&mut daemon, &root, sambl_wire::TestingSettings::default());
        let now = Arc::clone(clock);
        daemon.checks.awake = crate::awake::AwakeClock::fake(move || now.load(Ordering::SeqCst));
        let free = Arc::clone(free);
        daemon.set_memory_probe(move || {
            Some(FreeMemory {
                commit: free.load(Ordering::SeqCst) << 20,
                ram: 8 << 30,
                ..Default::default()
            })
        });
        (dir, daemon, run)
    }

    #[test]
    fn a_held_check_starts_only_after_the_headroom_held_for_the_settle_time() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let free = Arc::new(AtomicU64::new(3072));
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let (_dir, mut daemon, run) = held_daemon("settle-hold", &free, &clock);
        let estimate = Some(3 << 30);
        let ask = |daemon: &mut Daemon| {
            daemon
                .start_memory_hold("check-7", &run.id, None, "a check", estimate)
                .unwrap()
        };
        // 3 GiB free, 2 GiB floor + 3 GiB needed: it waits, and says so.
        assert_eq!(
            ask(&mut daemon).as_deref(),
            Some("waiting: memory, 3.0 GiB free, 5.0 GiB needed (2.0 GiB heavy floor + 3.0 GiB for a check); it starts by itself once that is free")
        );
        // Enough now, but only for a moment: no "free again after 0 s".
        free.store(5120, Ordering::SeqCst);
        let wait = ask(&mut daemon).expect("still held");
        assert_eq!(
            wait,
            "waiting: memory, 5.0 GiB free, 5.0 GiB needed (2.0 GiB heavy floor + 3.0 GiB for a check); free for 0 s of the 20 s it must stay free before it starts"
        );
        clock.fetch_add(15_000, Ordering::SeqCst);
        assert!(ask(&mut daemon).is_some(), "15 s is not enough");
        // A dip starts the count again.
        free.store(4096, Ordering::SeqCst);
        assert!(ask(&mut daemon).unwrap().contains("it starts by itself"));
        free.store(6144, Ordering::SeqCst);
        clock.fetch_add(10_000, Ordering::SeqCst);
        assert!(ask(&mut daemon)
            .unwrap()
            .contains("free for 0 s of the 20 s"));
        clock.fetch_add(19_000, Ordering::SeqCst);
        assert!(ask(&mut daemon)
            .unwrap()
            .contains("free for 19 s of the 20 s"));
        clock.fetch_add(1_000, Ordering::SeqCst);
        assert_eq!(ask(&mut daemon), None, "held for 20 s: it starts");
        assert!(daemon.memory.held.is_empty());
        // Never held: a check that fits starts at once.
        assert_eq!(ask(&mut daemon), None);
    }

    #[test]
    fn light_or_heavy_follows_the_known_peak_then_the_kind() {
        use std::sync::atomic::AtomicU64;
        let free = Arc::new(AtomicU64::new(1900));
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let (_dir, mut daemon, run) = held_daemon("light-kind", &free, &clock);
        let fmt = "cargo fmt --all -- --check";
        let test = "cargo test -p api --lib";
        let node = "node --test scripts/x.test.mjs";
        let light =
            |daemon: &Daemon, command: &str| daemon.command_light(&run.id, command, 0).unwrap();
        // No history: its kind decides; no known kind is heavy.
        assert_eq!(light(&daemon, fmt), Some(Some(SMALL_COMMAND_PEAK)));
        assert_eq!(light(&daemon, node), Some(Some(NODE_SCRIPT_PEAK)));
        assert_eq!(light(&daemon, test), None);
        assert_eq!(light(&daemon, "echo hello"), None);
        // A recorded peak decides over the kind.
        daemon.record_command_peak(&run.id, test, 300 << 20);
        assert_eq!(light(&daemon, test), Some(Some(375 << 20)));
        daemon.record_command_peak(&run.id, node, 1500 << 20);
        assert_eq!(light(&daemon, node), None);
        use sambl_wire::CommandLimits;
        // A check step: by its peak, or by the `[sambl light]` mark, which
        // keeps its own estimate (its peak, else at most the light peak).
        let step = |command: &str, light: bool, remote: bool| CheckCommand {
            repo: String::new(),
            command: command.to_string(),
            dir: String::new(),
            kind: CheckStepKind::Test,
            remote,
            unchanged_since: None,
            knowledge: None,
            limits: CommandLimits::default(),
            inputs: Vec::new(),
            light,
        };
        let step_light =
            |daemon: &Daemon, step: &CheckCommand| daemon.step_light(&run.id, step, 0).unwrap();
        assert_eq!(
            step_light(&daemon, &step(fmt, false, false)),
            Some((LightBy::Peak, Some(SMALL_COMMAND_PEAK)))
        );
        assert_eq!(step_light(&daemon, &step(node, false, false)), None);
        assert_eq!(
            step_light(&daemon, &step(node, true, false)),
            Some((LightBy::Mark, Some(1875 << 20)))
        );
        assert_eq!(
            step_light(&daemon, &step("echo lint", true, false)),
            Some((LightBy::Mark, Some(LIGHT_COMMAND_PEAK)))
        );
        assert_eq!(
            step_light(&daemon, &step(fmt, true, false)),
            Some((LightBy::Mark, Some(SMALL_COMMAND_PEAK)))
        );
        // Run here after a fallback, a remote step's mark does not count.
        assert_eq!(step_light(&daemon, &step("echo lint", true, true)), None);

        // 1900 MiB free: under the heavy floor (2 GiB), over the commit
        // floor (1.5 GiB) plus 300 MiB. A light start goes at once, a heavy
        // one of the same size waits.
        let estimate = Some(300 << 20);
        assert_eq!(
            daemon
                .start_light_memory_hold("check-3", &run.id, None, "a light check", estimate)
                .unwrap(),
            None
        );
        let heavy = daemon
            .start_memory_hold("check-4", &run.id, None, "a check", estimate)
            .unwrap()
            .expect("a heavy start waits");
        assert!(
            heavy.contains("(2.0 GiB heavy floor + 300 MiB for a check)"),
            "{heavy}"
        );
        free.store(1700, std::sync::atomic::Ordering::SeqCst);
        let wait = daemon
            .start_light_memory_hold("check-3", &run.id, None, "a light check", estimate)
            .unwrap()
            .expect("short of the commit floor plus its estimate");
        assert_eq!(
            wait,
            "waiting: memory, 1.7 GiB free, 1.8 GiB needed (1.5 GiB commit floor + 300 MiB for a light check); it starts by itself once that is free"
        );

        // With the estimate setting at 0 nothing waits for memory.
        let mut settings = daemon.journal.global_settings().unwrap();
        settings.check_memory_estimate_mb = Some(0);
        daemon
            .execute(sambl_wire::Command::SettingsSet { settings })
            .unwrap();
        assert_eq!(light(&daemon, fmt), Some(None));
    }

    #[test]
    fn a_retry_after_a_memory_kill_waits_for_headroom_and_backs_off() {
        use std::sync::atomic::{AtomicU64, Ordering};
        // Plenty free right after the killed process exited.
        let free = Arc::new(AtomicU64::new(8192));
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let (_dir, mut daemon, run) = held_daemon("settle-retry", &free, &clock);
        // Refused at a 1.35 GiB limit: the retry needs more than that.
        let at_least = retry_estimate(1_448_083_456);
        let ask = |daemon: &mut Daemon| {
            daemon
                .start_memory_hold("check-9", &run.id, None, "a check command", Some(at_least))
                .unwrap()
        };
        daemon.hold_memory_retry(
            "check-9",
            &run.id,
            1,
            "waiting: memory, held before retry 1",
        );
        assert!(
            ask(&mut daemon)
                .unwrap()
                .contains("free for 0 s of the 20 s"),
            "not at once"
        );
        clock.fetch_add(20_000, Ordering::SeqCst);
        assert_eq!(ask(&mut daemon), None);
        // The second retry waits twice as long.
        daemon.hold_memory_retry(
            "check-9",
            &run.id,
            2,
            "waiting: memory, held before retry 2",
        );
        clock.fetch_add(1, Ordering::SeqCst);
        assert!(ask(&mut daemon).unwrap().contains("of the 40 s"));
        clock.fetch_add(39_000, Ordering::SeqCst);
        assert!(ask(&mut daemon).is_some());
        clock.fetch_add(1_000, Ordering::SeqCst);
        assert_eq!(ask(&mut daemon), None);
        // Low headroom: the retry waits for the floor plus what it needs.
        daemon.hold_memory_retry(
            "check-9",
            &run.id,
            1,
            "waiting: memory, held before retry 1",
        );
        free.store(3072, Ordering::SeqCst);
        let wait = ask(&mut daemon).unwrap();
        assert!(
            wait.starts_with("waiting: memory, 3.0 GiB free, 3.7 GiB needed (2.0 GiB heavy floor + 1.7 GiB for a check command)"),
            "{wait}"
        );
        clock.fetch_add(60_000, Ordering::SeqCst);
        assert!(
            ask(&mut daemon).is_some(),
            "short: time alone never starts it"
        );
    }
}
