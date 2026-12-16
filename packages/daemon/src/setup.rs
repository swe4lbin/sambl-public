//! Worktree setup commands. A workspace may configure a command per repo
//! (`WorkspaceSettings::setup_commands`, e.g. `npm ci --prefer-offline`)
//! that the daemon runs in every new worker checkout before its worker
//! starts, and in the checkout `sambl worker repo add` creates before the
//! call succeeds. Workers then never borrow dependencies from another
//! checkout: a `node_modules` junction into the user's checkout is how a
//! worktree removal once deleted a sibling folder.
//!
//! A command runs through the shell (`cmd /D /S /C` on Windows, `sh -c`
//! elsewhere) in the repo's checkout, its output in a log file under
//! `<worktree root>/sambl-setup-logs/`. Past its timeout its whole process
//! tree is killed. A failure or timeout fails the attempt with the reason
//! instead of starting its worker. Only configured commands run: the branch
//! listing merely suggests one per lockfile ([`suggestion`]). A checkout
//! that already ran the same command with the same lockfiles (a recycled
//! checkout, a shared plan worktree) is skipped.
//!
//! Serving, commands run on threads of their own, outside the daemon lock,
//! and `poll_exits` applies their outcome ([`Daemon::apply_setup_results`]);
//! direct callers (tests) run them inline.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sambl_wire::{
    workspace_key, AttemptSetup, AttemptStatus, Event, RepoSetup, RunId, SetupStatus, StageAttempt,
    StageId, WorkspaceSettings,
};

use crate::awake::AwakeClock;
use crate::{disk, multirepo, worktrees, Daemon, DaemonError};

/// Prefix of `sambl worker repo add`'s answer while the repo's setup command
/// runs; the CLI asks again until it is done.
pub(crate) const WAITING_FOR_SETUP: &str = "Waiting for the setup command";

/// Why a command was stopped before it finished: its attempt stopped, or
/// another repo's command of the same attempt failed.
const STOPPED: &str = "stopped before it finished";

/// Output kept on the attempt record; the log file has all of it.
const TAIL_CHARS: usize = 1500;

/// Setup logs older than this are deleted when a new one is written.
const LOG_KEEP: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// How often a running command is checked for its exit, timeout or stop.
const POLL: Duration = Duration::from_millis(100);

/// Longest accepted setup command.
const COMMAND_MAX: usize = 2000;

/// The suggested command per lockfile, in order of preference.
const SUGGESTIONS: [(&str, &str); 5] = [
    ("package-lock.json", "npm ci --prefer-offline"),
    (
        "pnpm-lock.yaml",
        "pnpm install --frozen-lockfile --prefer-offline",
    ),
    ("yarn.lock", "yarn install --frozen-lockfile"),
    ("bun.lock", "bun install --frozen-lockfile"),
    ("bun.lockb", "bun install --frozen-lockfile"),
];

/// A setup command matching the lockfile in `dir`, if it has one.
pub(crate) fn suggestion(dir: &Path) -> Option<String> {
    SUGGESTIONS
        .iter()
        .find(|(lockfile, _)| dir.join(lockfile).is_file())
        .map(|(_, command)| (*command).to_string())
}

/// One repo's setup command for one attempt's checkout.
#[derive(Debug, Clone)]
pub(crate) struct SetupJob {
    pub(crate) attempt_id: String,
    pub(crate) repo: String,
    pub(crate) command: String,
    pub(crate) dir: PathBuf,
    pub(crate) timeout: Duration,
    pub(crate) log_path: PathBuf,
    pub(crate) lockfile_key: Option<String>,
    /// Epoch ms.
    pub(crate) started_at: u64,
    /// The daemon-wide memory budget, then the command's own cap (a
    /// worker's, see `memory`): joined in that order before it runs.
    pub(crate) budget: Option<Arc<sambl_natives::memory::MemoryJob>>,
    pub(crate) memory: Option<Arc<sambl_natives::memory::MemoryJob>>,
    /// What `timeout` counts: awake time (`CheckRunner::awake`).
    pub(crate) awake: AwakeClock,
}

impl SetupJob {
    fn record(&self, status: SetupStatus) -> AttemptSetup {
        AttemptSetup {
            repo: self.repo.clone(),
            command: self.command.clone(),
            path: self.dir.to_string_lossy().into_owned(),
            status,
            started_at: self.started_at.to_string(),
            duration_ms: None,
            error: None,
            log_path: Some(self.log_path.to_string_lossy().into_owned()),
            output_tail: None,
            lockfile_key: self.lockfile_key.clone(),
            peak_commit: None,
        }
    }
}

/// How a setup command ended.
#[derive(Debug)]
pub(crate) struct SetupRun {
    pub(crate) duration: Duration,
    pub(crate) result: Result<(), String>,
    /// The last lines of its output.
    pub(crate) tail: String,
    /// Its exit code, when it exited by itself.
    pub(crate) exit_code: Option<i32>,
    /// Peak commit of its tree (its own memory job's), for the command's
    /// next estimate.
    pub(crate) peak: Option<u64>,
}

/// Run `job` until it exits, times out or `stop` is set. Blocking.
pub(crate) fn run(job: &SetupJob, stop: &AtomicBool) -> SetupRun {
    let started = Instant::now();
    let mut exit_code = None;
    let result = run_logged(job, stop, &mut exit_code);
    SetupRun {
        duration: started.elapsed(),
        result,
        tail: tail(&job.log_path),
        exit_code,
        peak: job
            .memory
            .as_deref()
            .and_then(|memory| memory.memory().ok())
            .map(|memory| memory.peak_job)
            .filter(|peak| *peak > 0),
    }
}

fn run_logged(
    job: &SetupJob,
    stop: &AtomicBool,
    exit_code: &mut Option<i32>,
) -> Result<(), String> {
    use std::io::Write;
    if stop.load(Ordering::SeqCst) {
        return Err(STOPPED.into());
    }
    if let Some(dir) = job.log_path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("create {}: {error}", dir.display()))?;
        prune_logs(dir);
    }
    let mut log = std::fs::File::create(&job.log_path)
        .map_err(|error| format!("create {}: {error}", job.log_path.display()))?;
    let _ = writeln!(log, "$ {}\n# in {}\n", job.command, job.dir.display());
    let output = |log: &std::fs::File| {
        log.try_clone()
            .map(std::process::Stdio::from)
            .map_err(|error| format!("log {}: {error}", job.log_path.display()))
    };
    let mut command = shell(&job.command);
    // Suspended until it is in its job, so nothing it starts escapes it.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(worktrees::CREATE_NO_WINDOW | sambl_natives::job::CREATE_SUSPENDED);
    }
    let mut child = command
        .current_dir(&job.dir)
        .stdin(std::process::Stdio::null())
        .stdout(output(&log)?)
        .stderr(output(&log)?)
        .spawn()
        .map_err(|error| format!("could not start: {error}"))?;
    // Inside the memory budget, everything the command starts is killed
    // with it on a timeout; on Windows also leftovers once it exits (the
    // job closes). Its own memory cap nests inside that.
    if let Some(budget) = &job.budget {
        if let Err(error) = budget.adopt(child.id()) {
            tracing::warn!(%error, command = %job.command, "setup command runs outside the memory budget");
        }
    }
    let tree = sambl_natives::job::ReapJob::new().ok();
    if let Some(tree) = &tree {
        let _ = tree.adopt(child.id());
    }
    if let Some(memory) = &job.memory {
        if let Err(error) = memory.adopt(child.id()) {
            tracing::warn!(%error, command = %job.command, "setup command runs without a memory limit");
        }
    }
    #[cfg(windows)]
    if let Err(error) = sambl_natives::job::resume(child.id()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("could not start: {error}"));
    }
    // Awake time: a PC asleep meanwhile does not time it out on waking.
    let deadline = job.awake.deadline(job.timeout);
    let status = loop {
        let halt = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if stop.load(Ordering::SeqCst) => STOPPED.to_string(),
            Ok(None) if deadline.passed() => {
                format!("timed out after {}", human(job.timeout))
            }
            Ok(None) => {
                std::thread::sleep(POLL);
                continue;
            }
            Err(error) => format!("wait: {error}"),
        };
        if let Some(tree) = &tree {
            let _ = tree.terminate();
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = writeln!(log, "\n# {halt}");
        return Err(halt);
    };
    let _ = writeln!(log, "\n# {status}");
    *exit_code = status.code();
    if status.success() {
        return Ok(());
    }
    let mut error = match status.code() {
        Some(code) => format!("exited with code {code}"),
        None => "was killed".into(),
    };
    if let Some(limit) = job.memory.as_deref().and_then(capped_out) {
        error.push_str(&format!(
            " after reaching its {} memory limit",
            crate::memory::size(limit)
        ));
        let _ = writeln!(log, "# {error}");
    }
    Err(error)
}

/// The cap of `memory` when its tree came within 64 MiB of it (an
/// allocation past it was refused, most likely); `None` otherwise.
fn capped_out(memory: &sambl_natives::memory::MemoryJob) -> Option<u64> {
    let used = memory.memory().ok()?;
    (used.limit > 0 && used.peak_job.saturating_add(64 << 20) >= used.limit).then_some(used.limit)
}

/// `command` run by the platform shell, without a console window. On
/// Windows its `git` is the real one, not Git's launcher
/// (`sambl_natives::git::child_path`).
pub(crate) fn shell(command: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut shell = worktrees::quiet_command("cmd");
        // `/S` drops the outer quotes and runs the rest exactly as typed.
        shell
            .args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{command}\""))
            .env(
                "PATH",
                sambl_natives::git::child_path(&std::env::var_os("PATH").unwrap_or_default()),
            );
        shell
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        let mut shell = std::process::Command::new("sh");
        // Its own process group, so a timeout kills the whole tree.
        shell.arg("-c").arg(command).process_group(0);
        shell
    }
}

/// The last lines of the log at `path`, at most [`TAIL_CHARS`].
fn tail(path: &Path) -> String {
    tail_chars(path, TAIL_CHARS)
}

/// The last lines of the file at `path`, at most `max` characters, starting
/// at a whole line.
pub(crate) fn tail_chars(path: &Path, max: usize) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(4 * max as u64)));
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_end();
    let chars = text.chars().count();
    if chars <= max {
        return text.to_string();
    }
    let cut: String = text.chars().skip(chars - max).collect();
    // Start at a whole line.
    match cut.split_once('\n') {
        Some((_, rest)) if !rest.is_empty() => rest.to_string(),
        _ => cut,
    }
}

/// Delete logs in `dir` older than [`LOG_KEEP`].
pub(crate) fn prune_logs(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > LOG_KEEP);
        if old && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `42 s`, `3 min 5 s`, `15 min`.
pub(crate) fn human(duration: Duration) -> String {
    let secs = duration.as_secs();
    match (secs / 60, secs % 60) {
        (0, secs) => format!("{secs} s"),
        (min, 0) => format!("{min} min"),
        (min, secs) => format!("{min} min {secs} s"),
    }
}

fn repo_label(repo: &str) -> String {
    if repo.is_empty() {
        "the repo".into()
    } else {
        format!("`{repo}`")
    }
}

/// `<attempt>.log`, or `<attempt>-<repo>.log` with the repo path flattened.
fn log_name(attempt_id: &str, repo: &str) -> String {
    let repo: String = repo
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    if repo.is_empty() {
        format!("{attempt_id}.log")
    } else {
        format!("{attempt_id}-{repo}.log")
    }
}

/// Whether `job`'s command already succeeded (or was skipped) in the same
/// checkout with the same lockfiles, and the dependencies are still there
/// (a real `node_modules` folder, not a link).
fn already_set_up(attempts: &[StageAttempt], job: &SetupJob) -> bool {
    let Some(key) = &job.lockfile_key else {
        return false;
    };
    let installed = job.dir.join("node_modules");
    if worktrees::is_link_path(&installed) || !installed.is_dir() {
        return false;
    }
    attempts
        .iter()
        .flat_map(|attempt| &attempt.setup)
        .any(|record| {
            record.repo == job.repo
                && record.command == job.command
                && matches!(record.status, SetupStatus::Done | SetupStatus::Skipped)
                && record.lockfile_key.as_deref() == Some(key.as_str())
                && disk::same_path(Path::new(&record.path), &job.dir)
        })
}

/// What happens once an attempt's setup commands are done.
pub(crate) enum AfterSetup {
    /// Start the attempt's worker in `cwd`, or fail the attempt.
    Launch {
        run_id: RunId,
        stage_id: StageId,
        cwd: String,
    },
    /// `sambl worker repo add`: the worker asks again for the outcome.
    RepoAdd,
}

struct Pending {
    after: AfterSetup,
    /// Commands still running.
    remaining: usize,
    /// Why the first command failed.
    failure: Option<String>,
    stop: Arc<AtomicBool>,
}

struct Finished {
    job: SetupJob,
    run: SetupRun,
}

/// Setup commands in flight, by attempt id.
#[derive(Default)]
pub(crate) struct SetupState {
    pending: HashMap<String, Pending>,
    /// Filled by the command threads, drained by `apply_setup_results`.
    finished: Arc<Mutex<Vec<Finished>>>,
}

impl Daemon {
    /// Whether `attempt_id`'s setup commands are running.
    pub(crate) fn setup_pending(&self, attempt_id: &str) -> bool {
        self.setups.pending.contains_key(attempt_id)
    }

    /// Whether any setup command runs (the memory gate: it may free some).
    pub(crate) fn setups_running(&self) -> bool {
        !self.setups.pending.is_empty()
    }

    /// Whether the active attempt of `stage_id` is being set up, or its
    /// checkout prepared (`prepare`).
    pub(crate) fn stage_setting_up(&self, run_id: &RunId, stage_id: &StageId) -> bool {
        self.active_attempt(run_id, stage_id)
            .ok()
            .flatten()
            .is_some_and(|attempt| {
                self.setup_pending(&attempt.id) || self.prepare_pending(&attempt.id)
            })
    }

    /// The setup command configured for `repo`.
    fn configured_setup<'a>(settings: &'a WorkspaceSettings, repo: &str) -> Option<&'a RepoSetup> {
        settings
            .setup_commands
            .iter()
            .find(|setup| setup.repo == repo && !setup.command.trim().is_empty())
    }

    /// The setup commands to run in `attempt`'s plan-branch checkout (only
    /// `repo`'s when given). A command this attempt already ran is left
    /// out; one done in the same checkout with the same lockfiles is
    /// recorded as skipped. Legacy attempts, which have no recorded
    /// checkout, get none.
    fn setup_jobs(
        &mut self,
        attempt: &StageAttempt,
        only: Option<&str>,
    ) -> Result<(Vec<SetupJob>, Vec<u64>), DaemonError> {
        let mut seqs = Vec::new();
        let Some(checkout) = Self::plan_checkout(attempt).cloned() else {
            return Ok((Vec::new(), seqs));
        };
        let Some(run) = self.run_by_id(&attempt.run_id) else {
            return Ok((Vec::new(), seqs));
        };
        let settings = self.workspace_settings_of(&run);
        if settings.setup_commands.is_empty() {
            return Ok((Vec::new(), seqs));
        }
        let targets: Vec<(String, String)> = if checkout.repos.is_empty() {
            vec![(String::new(), checkout.path.clone())]
        } else {
            checkout
                .repos
                .iter()
                .map(|repo| (repo.repo.clone(), repo.path.clone()))
                .collect()
        };
        let attempts = self.journal.attempts()?;
        let logs = self
            .worktree_base_of(&run)
            .join("sambl-setup-logs")
            .join(&self.instance_id);
        let mut jobs = Vec::new();
        for (repo, path) in targets {
            if only.is_some_and(|only| only != repo) {
                continue;
            }
            let Some(setup) = Self::configured_setup(&settings, &repo) else {
                continue;
            };
            let command = setup.command.trim().to_string();
            let done_here = attempt.setup.iter().any(|record| {
                record.repo == repo
                    && record.command == command
                    && matches!(record.status, SetupStatus::Done | SetupStatus::Skipped)
            });
            if done_here {
                continue;
            }
            let dir = PathBuf::from(path);
            let job = SetupJob {
                attempt_id: attempt.id.clone(),
                log_path: logs.join(log_name(&attempt.id, &repo)),
                lockfile_key: worktrees::checkout_lockfile_key(&dir),
                repo,
                command,
                timeout: setup.timeout(),
                dir,
                started_at: Self::now_millis(),
                budget: None,
                memory: None,
                awake: self.checks.awake.clone(),
            };
            if already_set_up(&attempts, &job) {
                let mut record = job.record(SetupStatus::Skipped);
                record.log_path = None;
                seqs.push(self.journal.append(&Event::AttemptSetupUpdated {
                    attempt_id: attempt.id.clone(),
                    setup: record,
                })?);
                continue;
            }
            jobs.push(job);
        }
        Ok((jobs, seqs))
    }

    /// Run `attempt`'s setup commands, then start its worker in `cwd`;
    /// without any to run, start it at once.
    pub(crate) fn set_up_and_launch(
        &mut self,
        run_id: &RunId,
        stage: &sambl_wire::Stage,
        attempt: StageAttempt,
        cwd: String,
    ) -> Result<Vec<u64>, DaemonError> {
        let (jobs, mut seqs) = self.setup_jobs(&attempt, None)?;
        if jobs.is_empty() {
            // Skipped commands are on the record the brief reads.
            let attempt = self.active_attempt(run_id, &stage.id)?.unwrap_or(attempt);
            seqs.extend(self.launch_worker(run_id, stage, attempt, cwd)?);
            return Ok(seqs);
        }
        seqs.extend(self.start_setups(
            jobs,
            AfterSetup::Launch {
                run_id: run_id.clone(),
                stage_id: stage.id.clone(),
                cwd,
            },
        )?);
        Ok(seqs)
    }

    /// Record `jobs` as running and start them: serving, each on a thread
    /// of its own; otherwise inline, applying the outcome at once.
    fn start_setups(
        &mut self,
        mut jobs: Vec<SetupJob>,
        after: AfterSetup,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(attempt_id) = jobs.first().map(|job| job.attempt_id.clone()) else {
            return Ok(Vec::new());
        };
        let mut seqs = Vec::new();
        // A worker's memory cap, inside the daemon-wide budget.
        let plan = self
            .journal
            .attempts()?
            .into_iter()
            .find(|attempt| attempt.id == attempt_id)
            .and_then(|attempt| self.run_by_id(&attempt.run_id));
        let limit = self.pane_memory_limit(plan.as_ref(), true)?;
        for job in &mut jobs {
            job.budget = self.memory_budget()?;
            job.memory = self.memory.setup_job(limit);
        }
        // Heavy jobs: each gets its share of the commit above the floor.
        self.resize_heavy_jobs();
        for job in &jobs {
            seqs.push(self.journal.append(&Event::AttemptSetupUpdated {
                attempt_id: attempt_id.clone(),
                setup: job.record(SetupStatus::Running),
            })?);
            tracing::info!(attempt = %attempt_id, repo = %job.repo, command = %job.command, dir = %job.dir.display(), "setup command started");
        }
        let stop = match self.setups.pending.get_mut(&attempt_id) {
            Some(pending) => {
                pending.remaining += jobs.len();
                Arc::clone(&pending.stop)
            }
            None => {
                let stop = Arc::new(AtomicBool::new(false));
                self.setups.pending.insert(
                    attempt_id,
                    Pending {
                        after,
                        remaining: jobs.len(),
                        failure: None,
                        stop: Arc::clone(&stop),
                    },
                );
                stop
            }
        };
        for job in jobs {
            let finished = Arc::clone(&self.setups.finished);
            let stop = Arc::clone(&stop);
            let work = move || {
                // A panic still reports: else the attempt waited in setup for good.
                let run =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&job, &stop)))
                        .unwrap_or_else(|_| SetupRun {
                            duration: Duration::ZERO,
                            result: Err("the setup command's thread panicked".into()),
                            tail: String::new(),
                            exit_code: None,
                            peak: None,
                        });
                // The attempt fails anyway: its other commands stop.
                if run.result.is_err() {
                    stop.store(true, Ordering::SeqCst);
                }
                finished
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(Finished { job, run });
            };
            if self.serving {
                std::thread::spawn(work);
            } else {
                work();
            }
        }
        if !self.serving {
            seqs.extend(self.apply_setup_results()?);
        }
        Ok(seqs)
    }

    /// Record the setup commands that finished. Once all of an attempt's
    /// are done its worker starts, or the attempt fails with the first
    /// failure's reason.
    pub fn apply_setup_results(&mut self) -> Result<Vec<u64>, DaemonError> {
        let finished = std::mem::take(
            &mut *self
                .setups
                .finished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let mut seqs = Vec::new();
        // Their heavy jobs are gone: their shares go to the others.
        let ended = !finished.is_empty();
        for Finished { job, run } in finished {
            let mut record = job.record(match run.result {
                Ok(()) => SetupStatus::Done,
                Err(_) => SetupStatus::Failed,
            });
            record.duration_ms = Some(run.duration.as_millis() as u64);
            record.error = run.result.as_ref().err().cloned();
            record.output_tail = (!run.tail.is_empty()).then(|| run.tail.clone());
            record.peak_commit = run.peak;
            if let Some(peak) = run.peak {
                if let Some(run_id) = self
                    .journal
                    .attempt(&job.attempt_id)?
                    .map(|attempt| attempt.run_id)
                {
                    self.record_command_peak(&run_id, &job.command, peak);
                }
            }
            match &run.result {
                Ok(()) => {
                    tracing::info!(attempt = %job.attempt_id, repo = %job.repo, ms = run.duration.as_millis() as u64, "setup command done")
                }
                Err(error) => {
                    tracing::warn!(attempt = %job.attempt_id, repo = %job.repo, %error, log = %job.log_path.display(), "setup command failed")
                }
            }
            seqs.push(self.journal.append(&Event::AttemptSetupUpdated {
                attempt_id: job.attempt_id.clone(),
                setup: record,
            })?);
            let Some(pending) = self.setups.pending.get_mut(&job.attempt_id) else {
                continue;
            };
            pending.remaining = pending.remaining.saturating_sub(1);
            if let Err(error) = &run.result {
                let reason = format!(
                    "setup command `{}` failed in {}: {error} after {}. Log: {}",
                    job.command,
                    repo_label(&job.repo),
                    human(run.duration),
                    job.log_path.display()
                );
                // A command stopped for another's failure is not the cause.
                let replace = match &pending.failure {
                    None => true,
                    Some(known) => known.contains(STOPPED) && error != STOPPED,
                };
                if replace {
                    pending.failure = Some(reason);
                }
            }
            if pending.remaining > 0 {
                continue;
            }
            let Some(pending) = self.setups.pending.remove(&job.attempt_id) else {
                continue;
            };
            if let AfterSetup::Launch {
                run_id,
                stage_id,
                cwd,
            } = pending.after
            {
                seqs.extend(self.after_setup(
                    &run_id,
                    &stage_id,
                    &job.attempt_id,
                    cwd,
                    pending.failure,
                )?);
            }
        }
        if ended {
            self.resize_heavy_jobs();
        }
        Ok(seqs)
    }

    /// Start the worker of a set-up attempt, or fail the attempt.
    fn after_setup(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
        attempt_id: &str,
        cwd: String,
        failure: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        // Stopped meanwhile (plan paused with stop workers, retried):
        // nothing starts.
        let Some(attempt) = self
            .active_attempt(run_id, stage_id)?
            .filter(|attempt| attempt.id == attempt_id && attempt.agent_id.is_none())
        else {
            return Ok(Vec::new());
        };
        let stage = self.stage_for_run(run_id, stage_id)?;
        if let Some(reason) = failure {
            return self.fail_unlaunched(
                run_id,
                attempt.id,
                &stage,
                format!("{reason}. The worker was not started; fix the setup command in Settings (this workspace) or the repo, then Retry"),
            );
        }
        // A paused plan starts it when resumed.
        if self.run_paused(run_id)? {
            return Ok(Vec::new());
        }
        self.launch_worker(run_id, &stage, attempt, cwd)
    }

    /// Stop the setup commands of attempts that are no longer in flight.
    pub fn stop_orphaned_setups(&mut self) {
        if self.setups.pending.is_empty() {
            return;
        }
        let Ok(attempts) = self.journal.attempts() else {
            return;
        };
        for (attempt_id, pending) in &self.setups.pending {
            let live = attempts.iter().any(|attempt| {
                attempt.id == *attempt_id
                    && matches!(
                        attempt.status,
                        AttemptStatus::Created | AttemptStatus::Running
                    )
            });
            if !live {
                pending.stop.store(true, Ordering::SeqCst);
            }
        }
    }

    /// `sambl worker repo add` of `rel`, whose checkout the attempt has:
    /// start its setup command if it has one to run, then answer with its
    /// state. Refused while it runs ([`WAITING_FOR_SETUP`], the CLI asks
    /// again) and when it failed.
    pub(crate) fn repo_add_setup(
        &mut self,
        attempt_id: &str,
        rel: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let find = |daemon: &Self| -> Result<StageAttempt, DaemonError> {
            daemon
                .journal
                .attempts()?
                .into_iter()
                .find(|attempt| attempt.id == attempt_id)
                .ok_or_else(|| DaemonError::Rejected(format!("unknown attempt {attempt_id}")))
        };
        let mut seqs = Vec::new();
        let attempt = find(self)?;
        let status = attempt
            .setup
            .iter()
            .find(|record| record.repo == rel)
            .map(|record| record.status);
        // Never run for this repo, or cut short by a daemon restart. A
        // failure is reported, not retried: the CLI asks in a loop.
        let start = match status {
            None => true,
            Some(SetupStatus::Running) => !self.setup_pending(attempt_id),
            Some(_) => false,
        };
        if start {
            let (jobs, more) = self.setup_jobs(&attempt, Some(rel))?;
            seqs.extend(more);
            if let Some(job) = jobs.first() {
                // Like a worker's start: not while it would not fit in
                // memory. The CLI asks again until it does.
                let key = format!("setup {attempt_id} {rel}");
                let cap = self.pane_memory_limit(self.run_by_id(&attempt.run_id).as_ref(), true)?;
                let estimate = self.command_estimate(&attempt.run_id, &job.command, false, cap)?;
                if let Some(wait) = self.start_memory_hold(
                    &key,
                    &attempt.run_id,
                    Some(attempt_id),
                    "a setup command",
                    estimate,
                )? {
                    return Err(DaemonError::Rejected(format!(
                        "{WAITING_FOR_SETUP} of {rel} (`{}`) to start, {wait}; `sambl worker repo add {rel}` succeeds once it is done",
                        job.command
                    )));
                }
                seqs.extend(self.start_setups(jobs, AfterSetup::RepoAdd)?);
            }
        }
        let attempt = find(self)?;
        let Some(record) = attempt.setup.iter().find(|record| record.repo == rel) else {
            return Ok(seqs);
        };
        match record.status {
            SetupStatus::Done | SetupStatus::Skipped => Ok(seqs),
            SetupStatus::Running => Err(DaemonError::Rejected(format!(
                "{WAITING_FOR_SETUP} of {rel} (`{}`) in {}; `sambl worker repo add {rel}` succeeds once it is done",
                record.command, record.path
            ))),
            SetupStatus::Failed => Err(DaemonError::Rejected(format!(
                "the checkout of {rel} was created at {}, but its setup command `{}` failed: {}. Log: {}. Install its dependencies in that checkout yourself, never by linking another checkout's folder, or ask with `sambl worker ask`",
                record.path,
                record.command,
                record.error.as_deref().unwrap_or("unknown error"),
                record.log_path.as_deref().unwrap_or("none"),
            ))),
        }
    }

    /// `WorkspaceSetSetupCommand`: set or (empty `command`) remove the setup
    /// command of `repo`.
    pub(crate) fn set_setup_command(
        &mut self,
        workspace_id: String,
        repo: &str,
        command: &str,
        timeout_secs: Option<u32>,
    ) -> Result<Vec<u64>, DaemonError> {
        let reject = |message: String| Err(DaemonError::Rejected(message));
        if !self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            return reject(format!("unknown workspace {workspace_id}"));
        }
        let repo = multirepo::normalize_repo(repo);
        if repo.split('/').any(|part| part == "..") || Path::new(&repo).is_absolute() {
            return reject(format!(
                "{repo:?} is not a path relative to the workspace root"
            ));
        }
        let command = command.trim();
        if command.contains(['\n', '\r']) {
            return reject("the setup command must be a single line".into());
        }
        if command.chars().count() > COMMAND_MAX {
            return reject(format!(
                "the setup command is longer than {COMMAND_MAX} characters"
            ));
        }
        if timeout_secs == Some(0) {
            return reject("the setup timeout must be at least 1 second".into());
        }
        let mut settings = self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.clone(),
                ..Default::default()
            });
        settings.setup_commands.retain(|setup| setup.repo != repo);
        if !command.is_empty() {
            settings.setup_commands.push(RepoSetup {
                repo,
                command: command.to_string(),
                timeout_secs,
            });
            settings.setup_commands.sort_by(|a, b| a.repo.cmp(&b.repo));
        }
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn what_a_setup_command_starts_dies_with_it() {
        let dir = sambl_test_fakes::scratch_dir();
        let pid_file = dir.join("grandchild.pid");
        let _ = std::fs::remove_file(&pid_file);
        let fake = sambl_test_fakes::fake_agent("omp");
        // The fake starts a child that idles on, and exits.
        let job = SetupJob {
            attempt_id: "attempt-setup".into(),
            repo: ".".into(),
            command: format!(
                "\"{}\" --spawn-grandchild \"{}\" --then-exit",
                fake.display(),
                pid_file.display()
            ),
            dir: dir.clone(),
            timeout: Duration::from_secs(60),
            log_path: dir.join("logs").join("setup.log"),
            lockfile_key: None,
            started_at: 0,
            budget: None,
            memory: None,
            awake: AwakeClock::system(),
        };
        let ran = run(&job, &AtomicBool::new(false));
        assert!(ran.result.is_ok(), "{ran:?}");
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("the grandchild wrote its id")
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while sambl_natives::kill::is_running(pid) {
            assert!(
                Instant::now() < deadline,
                "the setup command's child {pid} outlived it"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_setup_command_past_its_memory_cap_fails_and_says_so() {
        let dir = sambl_test_fakes::scratch_dir();
        let mut memory = crate::memory::PaneMemory::default();
        let budget = memory.budget(1 << 30);
        let job = SetupJob {
            attempt_id: "attempt-setup-memory".into(),
            repo: ".".into(),
            command: "powershell -NoLogo -NoProfile -NonInteractive -Command \"$b = New-Object byte[] (512MB); $b[0] = 1\"".into(),
            dir: dir.clone(),
            timeout: Duration::from_secs(60),
            log_path: dir.join("logs").join("setup-memory.log"),
            lockfile_key: None,
            started_at: 0,
            budget,
            memory: memory.job(256 << 20).map(Arc::new),
            awake: AwakeClock::system(),
        };
        let ran = run(&job, &AtomicBool::new(false));
        let error = ran.result.expect_err("the allocation is refused");
        assert!(
            error.contains("after reaching its 256 MiB memory limit"),
            "{error}"
        );
    }

    fn timed_job(name: &str, command: &str, timeout: Duration, awake: AwakeClock) -> SetupJob {
        let dir = sambl_test_fakes::scratch_dir();
        SetupJob {
            attempt_id: format!("attempt-{name}"),
            repo: ".".into(),
            command: command.into(),
            dir: dir.clone(),
            timeout,
            log_path: dir.join("logs").join(format!("{name}.log")),
            lockfile_key: None,
            started_at: 0,
            budget: None,
            memory: None,
            awake,
        }
    }

    /// A setup command's time limit counts awake time only: the PC "falls
    /// asleep" 200 ms into a 3 s command with a 1 s limit, and it finishes.
    #[test]
    fn a_setup_command_does_not_time_out_while_the_pc_sleeps() {
        let origin = Instant::now();
        let asleep = AwakeClock::fake(move || (origin.elapsed().as_millis() as u64).min(200));
        let job = timed_job(
            "setup-asleep",
            "ping -n 4 127.0.0.1 >nul",
            Duration::from_secs(1),
            asleep,
        );
        let ran = run(&job, &AtomicBool::new(false));
        assert!(ran.result.is_ok(), "{ran:?}");
        assert_eq!(ran.exit_code, Some(0));
        // Shown as wall time: it took its 3 s.
        assert!(ran.duration > Duration::from_secs(1), "{ran:?}");
    }

    /// Awake time past the limit kills it as before, with the same error:
    /// each wall second is an awake minute, so the 1 min limit passes
    /// within about a second.
    #[test]
    fn a_setup_command_times_out_once_its_awake_time_passes_the_limit() {
        let origin = Instant::now();
        let fast = AwakeClock::fake(move || origin.elapsed().as_millis() as u64 * 60);
        let job = timed_job(
            "setup-limit",
            "ping -n 30 127.0.0.1 >nul",
            Duration::from_secs(60),
            fast,
        );
        let ran = run(&job, &AtomicBool::new(false));
        assert_eq!(ran.result, Err("timed out after 1 min".to_string()));
        assert_eq!(ran.exit_code, None);
        assert!(ran.duration < Duration::from_secs(20), "{ran:?}");
        let log = std::fs::read_to_string(&job.log_path).unwrap();
        assert!(log.contains("# timed out after 1 min"), "{log}");
    }
}
