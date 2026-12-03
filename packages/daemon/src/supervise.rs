//! `sambld supervise`: run `sambld serve-http` as a child and start it again
//! when it crashes, so a daemon that died (for example an allocation-failure
//! abort while a worker used most of the machine's memory) is back within
//! seconds instead of when someone next runs `sambl`.
//!
//! - A clean exit (`sambl daemon stop`, Ctrl-C, SIGTERM; see
//!   [`sambl_natives::supervise::exit_is_clean`]) ends the supervisor too.
//! - A crash is logged with its exit code and time, then the daemon is
//!   started again after 1 s, 2 s, 5 s, 10 s, 30 s, then 60 s. The delay
//!   resets once a daemon stayed up for 10 minutes.
//! - A daemon that runs but does not answer `GET /health` (served under the
//!   daemon lock, so a deadlock or a stuck lock shows) is killed and counts
//!   as a crash ([`ProbePolicy`]).
//! - After 5 crashes within 10 minutes it gives up, says so in the log and
//!   leaves a `daemon-restarted` attention item in the journal, which the
//!   UI shows once a daemon serves it again.
//! - One supervisor per project and port: a lock file next to the journal.
//! - The restarted daemon records the crash as a `daemon-restarted`
//!   attention item ([`RESTART_INFO_ENV`], [`Daemon::record_daemon_restart`]).
//!
//! Its lines go to stderr, which is the daemon log when `sambl` started it
//! in the background; the child writes to the same log.

use crate::awake::AwakeClock;
use crate::lifecycle::{log_supervisor, timestamp_at};
use crate::{Daemon, DaemonError};
use sambl_natives::health::{self, Probe};
use sambl_natives::supervise::{describe_exit, exit_code, exit_is_clean, spawn_child};
use sambl_wire::{daemon_restarted_attention_id, AttentionItem, Event, ATTENTION_DAEMON_RESTARTED};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Set on a restarted daemon: JSON [`RestartInfo`] about the crash before.
pub const RESTART_INFO_ENV: &str = "SAMBLD_RESTART_INFO";

/// `serve-http` exit code when another daemon owns the journal. Not a
/// crash: someone else serves it, so the supervisor stops.
pub const JOURNAL_OWNED_EXIT: i32 = 2;
/// Supervisor exit code when another supervisor has this project and port.
pub const ALREADY_SUPERVISED_EXIT: i32 = 3;
/// Supervisor exit code after giving up on a crashing daemon.
pub const GAVE_UP_EXIT: i32 = 4;

/// Debug builds only: comma-separated backoff in milliseconds, so tests
/// need not wait out the real delays.
pub const BACKOFF_OVERRIDE_ENV: &str = "SAMBLD_SUPERVISE_BACKOFF_MS";

/// Debug builds only: `interval,timeout,failures,grace` of the liveness
/// probe (milliseconds, except `failures`), so tests need not wait minutes
/// for a hung daemon to be killed.
pub const PROBE_OVERRIDE_ENV: &str = "SAMBLD_SUPERVISE_PROBE_MS";

/// The crash before a restart, handed to the new daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartInfo {
    /// Exit code, `None` for a unix signal.
    pub exit_code: Option<i64>,
    /// `exit code 0xC0000409 (abort …)`, `signal 9`.
    pub exit: String,
    /// When the crashed daemon exited, epoch milliseconds.
    pub exited_at_ms: u64,
    pub log: Option<String>,
    /// Crashes within the give-up window, this one included.
    pub crashes: usize,
    /// It ran but stopped answering health checks, and the supervisor
    /// killed it.
    #[serde(default)]
    pub hung: bool,
}

/// When to restart and when to stop trying.
#[derive(Debug, Clone)]
pub struct Policy {
    /// Delay before the n-th restart in a row; the last one repeats.
    pub backoff: Vec<Duration>,
    /// Give up after `max_crashes` crashes within this window.
    pub window: Duration,
    pub max_crashes: usize,
    /// A daemon up this long resets the backoff.
    pub stable_after: Duration,
    pub probe: ProbePolicy,
}

/// The liveness probe: `GET /health` every `interval`, each with
/// `timeout`. After `failures` misses in a row the daemon is hung: the
/// supervisor kills it and restarts it like a crash. Misses count only
/// once it answered, or once `grace` passed since its start (opening the
/// journal and resuming panes can take a while).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbePolicy {
    pub interval: Duration,
    pub timeout: Duration,
    pub failures: u32,
    pub grace: Duration,
}

impl Default for ProbePolicy {
    /// About three minutes without an answer: longer than any legitimate
    /// hold of the daemon lock, a wake from sleep or a machine that pages
    /// hard. A hang kills every pane (they come back resumed), so err late.
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(20),
            timeout: Duration::from_secs(10),
            failures: 6,
            grace: Duration::from_secs(5 * 60),
        }
    }
}

impl ProbePolicy {
    /// `interval,timeout,failures,grace`; `None` unless all four parse.
    fn parse(list: &str) -> Option<Self> {
        let parts: Vec<u64> = list
            .split(',')
            .map(|part| part.trim().parse().ok())
            .collect::<Option<_>>()?;
        let [interval, timeout, failures, grace] = parts[..] else {
            return None;
        };
        Some(Self {
            interval: Duration::from_millis(interval),
            timeout: Duration::from_millis(timeout),
            failures: u32::try_from(failures).ok()?.max(1),
            grace: Duration::from_millis(grace),
        })
    }
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            backoff: [1, 2, 5, 10, 30, 60]
                .into_iter()
                .map(Duration::from_secs)
                .collect(),
            window: Duration::from_secs(10 * 60),
            max_crashes: 5,
            stable_after: Duration::from_secs(10 * 60),
            probe: ProbePolicy::default(),
        }
    }
}

impl Policy {
    /// The default, with [`BACKOFF_OVERRIDE_ENV`] applied in debug builds.
    pub fn from_env() -> Self {
        let mut policy = Self::default();
        #[cfg(debug_assertions)]
        if let Ok(list) = std::env::var(BACKOFF_OVERRIDE_ENV) {
            let backoff: Vec<_> = list
                .split(',')
                .filter_map(|ms| ms.trim().parse().ok())
                .map(Duration::from_millis)
                .collect();
            if !backoff.is_empty() {
                policy.backoff = backoff;
            }
        }
        #[cfg(debug_assertions)]
        if let Some(probe) = std::env::var(PROBE_OVERRIDE_ENV)
            .ok()
            .and_then(|list| ProbePolicy::parse(&list))
        {
            policy.probe = probe;
        }
        policy
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Restart(Duration),
    GiveUp,
}

/// Crash history: pure, so the policy is testable without processes.
#[derive(Debug)]
pub struct CrashTracker {
    policy: Policy,
    crashes: VecDeque<Instant>,
    streak: usize,
}

impl CrashTracker {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            crashes: VecDeque::new(),
            streak: 0,
        }
    }

    /// A daemon that ran for `uptime` crashed at `at`.
    pub fn record(&mut self, at: Instant, uptime: Duration) -> Decision {
        if uptime >= self.policy.stable_after {
            self.streak = 0;
        }
        self.crashes.push_back(at);
        while self
            .crashes
            .front()
            .is_some_and(|first| at.duration_since(*first) > self.policy.window)
        {
            self.crashes.pop_front();
        }
        if self.crashes.len() >= self.policy.max_crashes {
            return Decision::GiveUp;
        }
        let last = self.policy.backoff.len().saturating_sub(1);
        let delay = self
            .policy
            .backoff
            .get(self.streak.min(last))
            .copied()
            .unwrap_or_default();
        self.streak += 1;
        Decision::Restart(delay)
    }

    /// Crashes within the window, as of the last [`record`](Self::record).
    pub fn recent(&self) -> usize {
        self.crashes.len()
    }
}

pub struct Options {
    pub project: String,
    pub port: String,
    /// The daemon log this process's stderr goes to, when started by `sambl`.
    pub log: Option<PathBuf>,
    pub policy: Policy,
}

/// Supervise `serve-http` until it stops cleanly or crashes too often.
/// Returns the supervisor's exit code.
pub fn run(options: Options) -> i32 {
    let Options {
        project,
        port,
        log,
        policy,
    } = options;
    let journal = sambl_natives::journal_path(&project);
    let lock_dir = journal
        .parent()
        .map(|dir| dir.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let lock_name = format!(
        "supervisor-{}-{port}.lock",
        sambl_natives::project_key(&project)
    );
    let _lock = match sambl_natives::lock::LockFile::acquire_named(&lock_dir, &lock_name) {
        Ok(lock) => lock,
        Err(error) => {
            log_supervisor(&format!(
                "pid={} not started: another supervisor runs for this project on port {port} ({error})",
                std::process::id()
            ));
            return ALREADY_SUPERVISED_EXIT;
        }
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            log_supervisor(&format!("cannot find sambld itself: {error}"));
            return 1;
        }
    };
    let health_addr = port
        .parse::<u16>()
        .ok()
        .map(|port| SocketAddr::from(([127, 0, 0, 1], port)));
    log_supervisor(&format!(
        "start pid={} port={port} project={project}",
        std::process::id()
    ));
    let window = human(policy.window);
    let max_crashes = policy.max_crashes;
    let probe = policy.probe.clone();
    let mut tracker = CrashTracker::new(policy);
    let mut restart: Option<RestartInfo> = None;
    loop {
        let mut cmd = Command::new(&exe);
        cmd.args(["serve-http", "--project", &project, "--port", &port])
            .stdin(Stdio::null())
            .env_remove(RESTART_INFO_ENV);
        if let Some(info) = &restart {
            cmd.env(
                RESTART_INFO_ENV,
                serde_json::to_string(info).unwrap_or_default(),
            );
        }
        let started = Instant::now();
        let mut child = match spawn_child(&mut cmd) {
            Ok(child) => child,
            Err(error) => {
                log_supervisor(&format!(
                    "giving up: cannot start {} serve-http: {error}",
                    exe.display()
                ));
                return 1;
            }
        };
        let pid = child.id();
        log_supervisor(&format!("daemon pid={pid} started"));
        let dumps = sambl_natives::daemon_log::log_path(&project)
            .parent()
            .map(Path::to_path_buf);
        let watched = watch(
            &mut child,
            health_addr,
            &probe,
            dumps.as_deref(),
            &AwakeClock::system(),
        );
        let (status, hung) = match watched {
            Ok(Watched::Exited(status)) => (status, None),
            Ok(Watched::Hung {
                status,
                silent,
                stalled,
            }) => (status, Some((silent, stalled))),
            Err(error) => {
                log_supervisor(&format!("giving up: lost daemon pid={pid}: {error}"));
                return 1;
            }
        };
        let uptime = started.elapsed();
        let mut exit = describe_exit(&status);
        if let Some((silent, stalled)) = &hung {
            exit = if stalled.is_empty() {
                format!(
                    "no answer to health checks for {}; killed by the supervisor, {exit}",
                    human(*silent)
                )
            } else {
                format!(
                    "{} for {}; killed by the supervisor, {exit}",
                    stalled_text(stalled),
                    human(*silent)
                )
            };
        } else if exit_is_clean(&status) {
            log_supervisor(&format!(
                "daemon pid={pid} stopped cleanly ({exit}); not restarting, supervisor exits"
            ));
            return 0;
        } else if status.code() == Some(JOURNAL_OWNED_EXIT) {
            log_supervisor(&format!(
                "daemon pid={pid} exited: another daemon owns this journal; not restarting, supervisor exits"
            ));
            return JOURNAL_OWNED_EXIT;
        }
        let what = if hung.is_some() { "hung" } else { "crashed" };
        let exited_at = SystemTime::now();
        let decision = tracker.record(Instant::now(), uptime);
        let crashes = tracker.recent();
        let when = timestamp_at(exited_at);
        let up = human(uptime);
        let info = RestartInfo {
            exit_code: exit_code(&status),
            exit: exit.clone(),
            exited_at_ms: exited_at
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or_default(),
            log: log.as_ref().map(|path| path.display().to_string()),
            crashes,
            hung: hung.is_some(),
        };
        match decision {
            Decision::GiveUp => {
                log_supervisor(&format!(
                    "daemon pid={pid} {what} ({exit}) at {when} after {up} up. \
                     Giving up: {crashes} crashes within {window}. The daemon stays down; \
                     read the lines above for the cause, then run `sambl daemon start`"
                ));
                match record_give_up(&journal, &info) {
                    Ok(()) => log_supervisor(
                        "left a daemon-restarted attention item in the journal; the UI shows it once a daemon serves it again",
                    ),
                    Err(error) => {
                        log_supervisor(&format!("could not record the give-up in the journal: {error}"))
                    }
                }
                return GAVE_UP_EXIT;
            }
            Decision::Restart(delay) => {
                log_supervisor(&format!(
                    "daemon pid={pid} {what} ({exit}) at {when} after {up} up; \
                     restarting in {} (crash {crashes} of {max_crashes} within {window})",
                    human(delay)
                ));
                restart = Some(info);
                std::thread::sleep(delay);
            }
        }
    }
}

/// What a `/health` answer's `stalled` names mean: background threads that
/// stopped, or (`daemon-lock`) one holder that kept the daemon lock past
/// its limit (a deadlock; a lock only busy is no failed check).
fn stalled_text(stalled: &[String]) -> String {
    let threads: Vec<&str> = stalled
        .iter()
        .map(String::as_str)
        .filter(|name| *name != "daemon-lock")
        .collect();
    let lock =
        (threads.len() < stalled.len()).then_some("its daemon lock is stuck with one holder");
    let threads = (!threads.is_empty())
        .then(|| format!("its background thread {} stopped", threads.join(", ")));
    [lock.map(str::to_string), threads]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" and ")
}

enum Watched {
    Exited(ExitStatus),
    /// Killed after `silent` without a healthy answer; `stalled`: it
    /// answered last, naming background threads that stopped (`background`).
    Hung {
        status: ExitStatus,
        silent: Duration,
        stalled: Vec<String>,
    },
}

/// Wait for the daemon to exit while probing it. `addr` is `None` when the
/// port is not a number; then only the exit is watched. The startup grace
/// counts `awake` time: a PC that slept while the daemon started does not
/// end it at the wake, so a slow start still gets its whole grace.
fn watch(
    child: &mut Child,
    addr: Option<SocketAddr>,
    probe: &ProbePolicy,
    dumps: Option<&Path>,
    awake: &AwakeClock,
) -> std::io::Result<Watched> {
    let started = Instant::now();
    let grace = awake.deadline(probe.grace);
    let pid = child.id();
    let mut answered = false;
    let mut misses = 0;
    let mut last_answer = started;
    let mut stalled: Vec<String> = Vec::new();
    let mut next_probe = started + probe.interval.min(Duration::from_secs(1));
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Watched::Exited(status));
        }
        let Some(addr) = addr else {
            return child.wait().map(Watched::Exited);
        };
        if Instant::now() < next_probe {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        match health::probe(addr, probe.timeout) {
            Probe::Sambld { pid: answer } if answer == pid => {
                answered = true;
                misses = 0;
                last_answer = Instant::now();
                stalled.clear();
            }
            // It answers, but its wake pump or maintenance thread stopped:
            // a failed check like no answer.
            Probe::Stalled {
                pid: answer,
                threads,
            } if answer == pid => {
                if stalled != threads {
                    log_supervisor(&format!(
                        "daemon pid={pid} answers, but {}",
                        stalled_text(&threads)
                    ));
                }
                answered = true;
                misses += 1;
                stalled = threads;
            }
            _ if answered || grace.passed() => misses += 1,
            _ => {}
        }
        next_probe = Instant::now() + probe.interval;
        if misses < probe.failures {
            continue;
        }
        // It may have exited during the last probe: that is an exit.
        if let Some(status) = child.try_wait()? {
            return Ok(Watched::Exited(status));
        }
        let silent = last_answer.elapsed();
        log_supervisor(&format!(
            "daemon pid={pid} gave no answer to {misses} health checks in a row ({} without an answer); killing it",
            human(silent)
        ));
        // What it was stuck on, for after the restart (the newest few kept).
        if let Some(dir) = dumps {
            let path = dir.join(format!("sambld-hang-{pid}-{}.dmp", unix_secs()));
            match sambl_natives::dump::write_minidump(pid, &path) {
                Ok(()) => log_supervisor(&format!(
                    "wrote the hung daemon's stacks to {}",
                    path.display()
                )),
                Err(error) => log_supervisor(&format!("could not dump the hung daemon: {error}")),
            }
            sambl_natives::dump::prune_dumps(dir, "sambld-hang-", HANG_DUMPS_KEPT);
        }
        let _ = child.kill();
        let status = child.wait()?;
        return Ok(Watched::Hung {
            status,
            silent,
            stalled,
        });
    }
}

/// Minidumps of hung daemons kept in the log folder.
const HANG_DUMPS_KEPT: usize = 3;

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|at| at.as_secs())
        .unwrap_or_default()
}

/// After giving up the daemon is down, so nobody shows the user why. Leave
/// a `daemon-restarted` item in the journal (under the daemon lock, so no
/// daemon writes at the same time); the next daemon serves it.
fn record_give_up(journal: &Path, info: &RestartInfo) -> Result<(), String> {
    let lock_dir = journal.parent().unwrap_or_else(|| Path::new("."));
    let _lock = sambl_natives::lock::LockFile::acquire(lock_dir).map_err(|e| e.to_string())?;
    let mut journal = sambl_journal::Journal::open(journal).map_err(|e| e.to_string())?;
    journal
        .append(&Event::AttentionUpserted {
            item: restart_attention(info, true),
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The `daemon-restarted` item of a crash, a hang, or giving up.
fn restart_attention(info: &RestartInfo, gave_up: bool) -> AttentionItem {
    let at = timestamp_at(UNIX_EPOCH + Duration::from_millis(info.exited_at_ms));
    let mut label = if gave_up {
        format!(
            "The daemon supervisor gave up at {at} after {} crashes in 10 minutes (last: {}). \
             The daemon stayed down until it was started again",
            info.crashes, info.exit
        )
    } else if info.hung {
        format!(
            "The daemon stopped answering ({}) at {at} and was restarted",
            info.exit
        )
    } else {
        format!(
            "The daemon crashed ({}) at {at} and was restarted",
            info.exit
        )
    };
    if !gave_up && info.crashes > 1 {
        label.push_str(&format!(
            "; {} crashes in the last 10 minutes",
            info.crashes
        ));
    }
    if let Some(log) = &info.log {
        label.push_str(&format!(". Log: {log}"));
    }
    AttentionItem {
        id: daemon_restarted_attention_id(info.exited_at_ms),
        label,
        kind: Some(ATTENTION_DAEMON_RESTARTED.into()),
        exit_code: info.exit_code,
        log_path: info.log.clone(),
        ..AttentionItem::default()
    }
}

/// `850ms`, `5s`, `2m 5s`, `10m`.
fn human(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs == 0 {
        return format!("{}ms", duration.as_millis());
    }
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m {s}s"),
    }
}

impl Daemon {
    /// Record a restart after a crash as a `daemon-restarted` attention item.
    pub fn record_daemon_restart(&mut self, info: &RestartInfo) -> Result<u64, DaemonError> {
        Ok(self.journal.append(&Event::AttentionUpserted {
            item: restart_attention(info, false),
        })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_natives::supervise::describe_code;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn backoff_grows_to_the_cap_and_resets_after_a_stable_run() {
        let policy = Policy {
            max_crashes: 100,
            ..Policy::default()
        };
        let mut tracker = CrashTracker::new(policy);
        let start = Instant::now();
        let delays: Vec<_> = (0..8)
            .map(|i| tracker.record(start + secs(i * 1000), secs(60)))
            .collect();
        let expected: Vec<_> = [1, 2, 5, 10, 30, 60, 60, 60]
            .into_iter()
            .map(|s| Decision::Restart(secs(s)))
            .collect();
        assert_eq!(delays, expected);
        // Ten minutes up: the next crash starts over at 1 s.
        assert_eq!(
            tracker.record(start + secs(20_000), secs(600)),
            Decision::Restart(secs(1))
        );
    }

    #[test]
    fn gives_up_on_the_fifth_crash_within_ten_minutes() {
        let mut tracker = CrashTracker::new(Policy::default());
        let start = Instant::now();
        for i in 0..4 {
            assert!(matches!(
                tracker.record(start + secs(i * 30), secs(5)),
                Decision::Restart(_)
            ));
        }
        assert_eq!(tracker.record(start + secs(150), secs(5)), Decision::GiveUp);
        assert_eq!(tracker.recent(), 5);
    }

    #[test]
    fn crashes_older_than_the_window_do_not_count() {
        let mut tracker = CrashTracker::new(Policy::default());
        let start = Instant::now();
        // One crash every 3 minutes: never 5 within 10 minutes.
        for i in 0..10 {
            let decision = tracker.record(start + secs(i * 180), secs(170));
            assert!(matches!(decision, Decision::Restart(_)), "crash {i}");
            assert!(tracker.recent() <= 4);
        }
    }

    #[test]
    fn human_durations() {
        assert_eq!(human(Duration::from_millis(250)), "250ms");
        assert_eq!(human(secs(5)), "5s");
        assert_eq!(human(secs(600)), "10m");
        assert_eq!(human(secs(125)), "2m 5s");
    }

    #[test]
    fn a_restart_becomes_an_attention_item_with_exit_code_and_log() {
        let mut daemon = Daemon::in_memory().unwrap();
        let info = RestartInfo {
            exit_code: Some(0xC000_0409),
            exit: describe_code(0xC000_0409),
            exited_at_ms: 1_790_000_000_000,
            log: Some("C:\\data\\logs\\sambld-abcd1234.log".into()),
            crashes: 2,
            hung: false,
        };
        daemon.record_daemon_restart(&info).unwrap();
        let snapshot = daemon.snapshot().unwrap();
        let item = snapshot
            .attention
            .iter()
            .find(|item| item.kind.as_deref() == Some(ATTENTION_DAEMON_RESTARTED))
            .expect("daemon-restarted item");
        assert_eq!(item.id, "daemon-restarted-1790000000000");
        assert_eq!(item.exit_code, Some(0xC000_0409));
        assert_eq!(item.log_path, info.log);
        assert!(item.label.contains("0xC0000409"), "{}", item.label);
        assert!(item.label.contains("2 crashes"), "{}", item.label);
        assert!(item.run_id.is_none(), "daemon-wide");
    }

    #[test]
    fn a_stuck_daemon_lock_is_named_apart_from_stopped_threads() {
        let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert_eq!(
            stalled_text(&names(&["maintenance"])),
            "its background thread maintenance stopped"
        );
        assert_eq!(
            stalled_text(&names(&["daemon-lock"])),
            "its daemon lock is stuck with one holder"
        );
        assert_eq!(
            stalled_text(&names(&["wake-pump", "daemon-lock"])),
            "its daemon lock is stuck with one holder and its background thread wake-pump stopped"
        );
    }

    #[test]
    fn hangs_and_giving_up_have_their_own_labels() {
        let info = RestartInfo {
            exit_code: Some(1),
            exit: "no answer to health checks for 1m; killed by the supervisor, exit code 1".into(),
            exited_at_ms: 1_790_000_000_000,
            log: None,
            crashes: 1,
            hung: true,
        };
        let hung = restart_attention(&info, false);
        assert!(
            hung.label
                .starts_with("The daemon stopped answering (no answer"),
            "{}",
            hung.label
        );
        assert!(hung.label.ends_with("and was restarted"), "{}", hung.label);
        let gave_up = restart_attention(&RestartInfo { crashes: 5, ..info }, true);
        assert!(
            gave_up.label.contains("supervisor gave up"),
            "{}",
            gave_up.label
        );
        assert!(
            gave_up.label.contains("after 5 crashes"),
            "{}",
            gave_up.label
        );
        assert_eq!(gave_up.kind.as_deref(), Some(ATTENTION_DAEMON_RESTARTED));
        // Restart info from a supervisor that predates `hung` still decodes.
        let old: RestartInfo = serde_json::from_str(
            r#"{"exit_code":1,"exit":"exit code 1","exited_at_ms":1,"log":null,"crashes":1}"#,
        )
        .unwrap();
        assert!(!old.hung);
    }

    /// A process that lives about two seconds.
    fn short_lived() -> Child {
        let mut cmd = if cfg!(windows) {
            let mut cmd = std::process::Command::new("cmd");
            cmd.args(["/c", "ping -n 3 127.0.0.1 >nul"]);
            cmd
        } else {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("2");
            cmd
        };
        cmd.spawn().unwrap()
    }

    /// The startup grace counts awake time: a daemon that has not answered
    /// yet when the PC wakes from hours asleep is not counted as hung; once
    /// the grace passes awake, its misses count and it is killed.
    #[test]
    fn the_startup_grace_counts_awake_time_not_a_sleep() {
        // Nothing listens there: every probe is a miss.
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let probe = ProbePolicy {
            interval: Duration::from_millis(10),
            timeout: Duration::from_millis(50),
            failures: 2,
            grace: Duration::from_millis(100),
        };
        // Asleep: wall time runs past the grace, awake time stands still.
        let asleep = AwakeClock::fake(|| 1_000);
        let mut child = short_lived();
        let watched = watch(&mut child, Some(addr), &probe, None, &asleep).unwrap();
        assert!(
            matches!(watched, Watched::Exited(_)),
            "killed during the grace"
        );

        // An awake hour per wall millisecond: the grace passes, it is hung.
        let origin = Instant::now();
        let awake = AwakeClock::fake(move || origin.elapsed().as_millis() as u64 * 3_600_000);
        let mut child = short_lived();
        let watched = watch(&mut child, Some(addr), &probe, None, &awake).unwrap();
        assert!(
            matches!(watched, Watched::Hung { .. }),
            "not killed after the grace"
        );
    }

    #[test]
    fn probe_policy_override_parses_four_numbers() {
        assert_eq!(
            ProbePolicy::parse("200, 500,2,3000"),
            Some(ProbePolicy {
                interval: Duration::from_millis(200),
                timeout: Duration::from_millis(500),
                failures: 2,
                grace: Duration::from_millis(3000),
            })
        );
        assert_eq!(ProbePolicy::parse("200,500,2"), None);
        assert_eq!(ProbePolicy::parse("a,b,c,d"), None);
        assert_eq!(ProbePolicy::parse("1,1,0,1").unwrap().failures, 1);
        // The default kills only after minutes of silence, never a slow answer.
        let default = ProbePolicy::default();
        assert!(default.interval * default.failures >= Duration::from_secs(120));
    }
}
