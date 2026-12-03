//! Cloud workers, build stage 3 (docs/adr/009-cloud-workers.md, section 3
//! "Start and the session id"): start the session of a pushed cloud
//! attempt.
//!
//! The launcher is a clone of the workspace repo kept per workspace and
//! repo (`<data dir>/cloud-launch/<workspace>/<repo>`, `git clone --shared`
//! once, `origin` set to the pushed-to URL); before each start it fetches
//! the attempt's pushed branch and switches to it, because Claude Code
//! clones "your current directory's GitHub remote at your current branch"
//! (F2). `claude --cloud "<task>"` then runs there in a ConPTY of its own
//! (a piped start is refused, F4), with every `SAMBL_*`, `CLAUDE*` and
//! `ANTHROPIC*` variable removed, outside the daemon lock. Claude Code's
//! folder trust prompt is answered for the launcher folder only, when the
//! workspace auto-accepts it. The run is no journal pane: it has no
//! conversation to resume or wake, and it ends by itself within seconds.
//!
//! Its screen decides: `View: https://claude.ai/code/<session>?...` is a
//! started session (`CloudAttemptStarted`, the attempt then runs in the
//! cloud with no agent); an `Error:` line, or a non-zero exit, is a failed
//! start: the attempt fails and an attention item says why (with the Claude
//! GitHub App's install steps for "Repo is too large to teleport", F16).
//! A failed start is never retried on its own: each try may spend usage.
//! A launcher that ends or times out without either may have made a
//! session: the attempt runs, its session unknown until its status branch
//! names it (build stage 4). `CloudAttemptStarting` is journaled before the
//! launcher runs, so a restart never starts a session twice.
//!
//! A failed start that reads as the account's usage limit (build stage 6;
//! the exact text is unverified, F23) does not fail the attempt: it waits
//! (`CloudStartHeld`) with the line as its reason and a `cloud-usage-limit`
//! item offering "Start in the cloud again" (`CloudStartRetry`) and "Run
//! locally"; it is never started again on its own.

use crate::cloud;
use crate::cloud_push;
use crate::prepare::Access;
use crate::{screen, test_mode, trust, Daemon, DaemonError};
use sambl_wire::{
    workspace_key, AttemptStatus, AttentionItem, CloudAttempt, Event, Run, Stage, StageAttempt,
    StageStatus,
};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the launcher may run: the real one took 11 s for a start and
/// about 60 s to fail without the GitHub App.
pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(120);

/// The launcher's terminal: wide, so the `View:` URL never wraps.
const COLS: u16 = 240;
const ROWS: u16 = 40;

/// A failed start (`Error:` line or non-zero exit).
pub(crate) const ATTENTION_START_FAILED: &str = sambl_wire::ATTENTION_CLOUD_START_FAILED;
/// A start that showed no session: one may exist.
pub(crate) const ATTENTION_START_UNCONFIRMED: &str = "cloud-start-unconfirmed";

/// What Claude Code 2.1.283 printed without the Claude GitHub App (F4).
const APP_MISSING: &str = "Repo is too large to teleport";
/// Where the App is installed.
pub(crate) const APP_URL: &str = "https://github.com/apps/claude";

/// Variables the launcher never passes on, by prefix (ADR-009 section 4).
const DROPPED_ENV: [&str; 3] = ["SAMBL_", "CLAUDE", "ANTHROPIC"];

/// The one-line task of a cloud session: the brief is on its branch.
pub(crate) fn task(attempt_id: &str) -> String {
    format!(
        "Read {} on this branch and follow it (Sambl cloud worker {attempt_id}).",
        cloud_push::BRIEF_PATH
    )
}

/// What a launcher run came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartOutcome {
    /// `View:` named the session.
    Started {
        session: String,
        url: String,
        title: Option<String>,
    },
    /// No session: the `Error:` line (continuation rows joined) or the
    /// exit; `app_missing` for "Repo is too large to teleport".
    Failed { line: String, app_missing: bool },
    /// Ended or timed out without naming a session: one may exist.
    Unconfirmed { why: String },
}

/// Whether a failed start's or follow-up's line reads as the account's
/// usage limit rather than a broken start. Claude Code's wording for it is
/// unverified (ADR-009 F23), so this looks for the usual phrases.
pub(crate) fn is_usage_limit(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    [
        "usage limit",
        "rate limit",
        "limit reached",
        "reached your limit",
        "limit exceeded",
        "out of usage",
        "quota",
        "too many requests",
        "credit balance",
    ]
    .iter()
    .any(|phrase| line.contains(phrase))
}

/// `https://claude.ai/code/<session>?...` as (session, URL without query).
fn session_of(url: &str) -> Option<(String, String)> {
    let url = url.split_whitespace().next()?;
    let base = url.split(['?', '#']).next()?.trim_end_matches('/');
    if !base.starts_with("https://") {
        return None;
    }
    let (_, session) = base.split_once("/code/")?;
    (!session.is_empty() && !session.contains('/')).then(|| (session.to_string(), base.to_string()))
}

/// Read a launcher's rendered screen and exit code (`None`: timed out,
/// killed) the way the spike saw Claude Code print them (F4).
pub(crate) fn parse_start(screen: &str, exit: Option<u32>) -> StartOutcome {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    let title = lines
        .iter()
        .find_map(|line| line.strip_prefix("Created cloud session:"))
        .map(|title| title.trim().to_string())
        .filter(|title| !title.is_empty());
    if let Some((session, url)) = lines
        .iter()
        .find_map(|line| line.strip_prefix("View:"))
        .and_then(session_of)
    {
        return StartOutcome::Started {
            session,
            url,
            title,
        };
    }
    if let Some(at) = lines.iter().position(|line| line.starts_with("Error:")) {
        let mut line = lines[at].to_string();
        for more in lines[at + 1..].iter().take_while(|more| !more.is_empty()) {
            line.push(' ');
            line.push_str(more);
        }
        let line: String = line.chars().take(400).collect();
        return StartOutcome::Failed {
            app_missing: line.contains(APP_MISSING),
            line,
        };
    }
    match exit {
        Some(0) => StartOutcome::Unconfirmed {
            why: "claude --cloud ended without naming a session".into(),
        },
        Some(code) => StartOutcome::Failed {
            line: format!("claude --cloud exited {code} without a session"),
            app_missing: false,
        },
        None => StartOutcome::Unconfirmed {
            why: format!(
                "claude --cloud named no session within {} s and was stopped",
                START_TIMEOUT.as_secs()
            ),
        },
    }
}

/// The last non-blank lines of a launcher's screen, for an attention item.
fn tail_lines(screen: &str) -> Vec<String> {
    let lines: Vec<String> = screen
        .lines()
        .map(|line| line.trim_end().to_string())
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(12)..].to_vec()
}

/// Make or refresh the launcher clone `dir` of `source` (the workspace
/// repo) and put it on `branch` as `origin` (`url`) has it.
pub(crate) fn prepare_launcher(
    dir: &Path,
    source: &Path,
    url: &str,
    branch: &str,
) -> Result<(), String> {
    let git = |dir: &Path, args: &[&str], timeout: Duration| {
        crate::release::git_timed(dir, args, timeout)
    };
    let local = Duration::from_secs(120);
    if !dir.join(".git").exists() {
        // A clone cut short: it is ours, made again.
        if dir.exists() {
            std::fs::remove_dir_all(dir)
                .map_err(|error| format!("remove the half-made {}: {error}", dir.display()))?;
        }
        let parent = dir.parent().ok_or("the launcher folder has no parent")?;
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
        git(
            parent,
            &[
                "clone",
                "-q",
                "--shared",
                "--no-checkout",
                &source.to_string_lossy(),
                &dir.to_string_lossy(),
            ],
            local,
        )?;
    }
    git(dir, &["remote", "set-url", "origin", url], local)?;
    git(
        dir,
        &[
            "fetch",
            "-q",
            "--no-tags",
            "origin",
            &format!("+refs/heads/{branch}:refs/remotes/origin/{branch}"),
        ],
        crate::release::NETWORK_TIMEOUT,
    )?;
    git(
        dir,
        &[
            "switch",
            "-q",
            "--discard-changes",
            "--track",
            "-C",
            branch,
            &format!("origin/{branch}"),
        ],
        local,
    )?;
    Ok(())
}

/// The names of the variables to drop from the launcher's environment.
pub(crate) fn dropped_env() -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            DROPPED_ENV.iter().any(|prefix| upper.starts_with(prefix))
        })
        .collect()
}

/// Answers Claude Code's folder trust prompt in the launcher, like
/// `trust::check_trust` does for panes: arrows to "Yes, I trust this
/// folder", then Enter, each retried a few times. Never "No", never Esc.
#[derive(Default)]
struct TrustAnswer {
    arrows: u32,
    enters: u32,
    last_key: Option<(Instant, Option<usize>)>,
    first_seen: Option<Instant>,
}

impl TrustAnswer {
    /// The key to press for `prompt`, if any; `Err` when it is stuck.
    fn next(&mut self, prompt: &trust::TrustPrompt) -> Result<Option<&'static [u8]>, String> {
        if !prompt.complete {
            return Ok(None);
        }
        let first = *self.first_seen.get_or_insert_with(Instant::now);
        if let Some((at, before)) = self.last_key {
            let wait = if before == Some(prompt.yes_row) {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(1500)
            };
            if prompt.selected == before && at.elapsed() < wait {
                return Ok(None);
            }
        }
        let key = match prompt.selected {
            Some(row) if row == prompt.yes_row => {
                if self.enters >= 3 {
                    return Err("the trust prompt stayed after Enter".into());
                }
                self.enters += 1;
                trust::ENTER
            }
            Some(row) => {
                if self.arrows >= 6 {
                    return Err("the selection did not reach \"Yes, I trust this folder\"".into());
                }
                self.arrows += 1;
                if row < prompt.yes_row {
                    trust::DOWN
                } else {
                    trust::UP
                }
            }
            None if first.elapsed() >= Duration::from_secs(15) => {
                return Err("no option of the trust prompt is marked as selected".into())
            }
            None => return Ok(None),
        };
        self.last_key = Some((Instant::now(), prompt.selected));
        Ok(Some(key))
    }
}

/// A launcher run: its rendered screen and exit code (`None`: stopped).
pub(crate) struct Launched {
    pub screen: String,
    pub exit: Option<u32>,
    /// Stopped at the trust prompt, and why: nothing was started.
    pub trust_refused: Option<String>,
}

/// Drive a spawned launcher to its end (or `timeout`): answer the trust
/// prompt for `dir` when `auto_trust`, collect what it prints.
fn drive(
    pty: sambl_natives::pty::RealPty,
    dir: &Path,
    auto_trust: bool,
    timeout: Duration,
) -> Launched {
    let (master, mut reader, writer, mut child) = pty.into_parts();
    let writer = Arc::new(Mutex::new(writer));
    let output = Arc::new(Mutex::new(Vec::<u8>::new()));
    let pump = std::thread::Builder::new()
        .name("sambl-cloud-launcher".into())
        .spawn({
            let writer = Arc::clone(&writer);
            let output = Arc::clone(&output);
            move || {
                let mut stage = Vec::new();
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    let n = match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    stage.extend_from_slice(&buf[..n]);
                    if crate::answer_pump_dsr(&mut stage, &writer).is_err() {
                        break;
                    }
                    let hold = sambl_natives::pty::trailing_partial(&stage);
                    let end = stage.len() - hold;
                    if let Ok(mut output) = output.lock() {
                        output.extend(stage.drain(..end));
                    }
                }
                if let Ok(mut output) = output.lock() {
                    output.append(&mut stage);
                }
            }
        })
        .ok();
    let started = Instant::now();
    let folder = dir.to_string_lossy().into_owned();
    let mut answer = TrustAnswer::default();
    let mut exit = None;
    let mut trust_refused = None;
    let mut seen = 0;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            exit = Some(status.exit_code());
            break;
        }
        if started.elapsed() >= timeout {
            break;
        }
        let bytes = output.lock().map(|bytes| bytes.clone()).unwrap_or_default();
        if bytes.len() != seen || answer.last_key.is_some() {
            seen = bytes.len();
            if let Some(prompt) = trust::parse_prompt(&screen::visible(&bytes, COLS, ROWS)) {
                let named = trust::trust_folder(&folder, prompt.folder.as_deref());
                let key = if !auto_trust {
                    Err("Claude Code asks whether to trust the launcher folder and auto-accept of its trust prompt is off for this workspace".to_string())
                } else if !named
                    .is_some_and(|named| trust::within(&named, dir) && trust::within(dir, &named))
                {
                    Err(format!(
                        "Claude Code's trust prompt names {}, not the launcher folder",
                        prompt.folder.as_deref().unwrap_or("another folder")
                    ))
                } else {
                    answer.next(&prompt)
                };
                match key {
                    Ok(Some(key)) => {
                        if let Ok(mut writer) = writer.lock() {
                            let _ = writer.write_all(key);
                            let _ = writer.flush();
                        }
                    }
                    Ok(None) => {}
                    Err(why) => {
                        trust_refused = Some(why);
                        break;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if exit.is_none() {
        if let Some(pid) = child.process_id() {
            let _ = sambl_natives::kill_tree(pid);
        }
        let _ = child.kill();
        let _ = child.wait();
    } else {
        // Output written just before the exit is still on its way.
        std::thread::sleep(Duration::from_millis(300));
    }
    // Closing the console can wait for its reader: never here.
    let _ = std::thread::Builder::new()
        .name("sambl-console-close".into())
        .spawn(move || drop(master));
    if let Some(pump) = pump {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !pump.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let bytes = output.lock().map(|bytes| bytes.clone()).unwrap_or_default();
    Launched {
        screen: screen::render(&bytes, COLS, ROWS),
        exit,
        trust_refused,
    }
}

/// Start the session of `attempt`, pushed as `cloud`: the launcher clone,
/// `CloudAttemptStarting`, the launcher, and what it came to, Git and the
/// launcher between looks.
pub(crate) fn start_session<A: Access>(
    d: &mut A,
    run: &Run,
    stage: &Stage,
    attempt: &StageAttempt,
    cloud: &CloudAttempt,
) -> Result<Vec<u64>, DaemonError> {
    let started = |d: &mut A, outcome: StartOutcome, screen: &str| {
        d.with(|d| d.record_cloud_start(&attempt.id, stage, outcome, tail_lines(screen)))
    };
    let failed = |line: String| StartOutcome::Failed {
        line,
        app_missing: false,
    };
    let Some(source) = Daemon::repo_dir(run, &cloud.repo) else {
        let outcome = failed("the repo is missing from the workspace".into());
        return started(d, outcome, "");
    };
    // Test mode starts only from a fake origin; the fake refuses others.
    if test_mode::active() && !cloud_push::is_fake_origin(&cloud.origin) {
        let outcome = failed(format!(
            "test mode starts cloud sessions only from a fake origin, not {}",
            cloud.origin
        ));
        return started(d, outcome, "");
    }
    let (dir, auto_trust) = d.with(|d| -> Result<_, DaemonError> {
        Ok((
            d.cloud_launcher_dir(run, &cloud.repo),
            d.auto_accept_claude_trust(Some(run))?,
        ))
    })?;
    if let Err(error) = prepare_launcher(&dir, &source, &cloud.origin, &cloud.branch) {
        let outcome = failed(format!("the launcher clone failed: {error}"));
        return started(d, outcome, "");
    }
    let task = task(&attempt.id);
    let spawned = d.with(|d| -> Result<_, DaemonError> {
        // Still this attempt's turn: not cancelled, not started meanwhile.
        if !d.cloud_start_due(&attempt.id)? {
            return Ok(None);
        }
        let mut seqs = vec![d.journal.append(&Event::CloudAttemptStarting {
            attempt_id: attempt.id.clone(),
            at: d.now().to_string(),
        })?];
        let why = format!("starting the cloud session from {}", cloud.branch);
        seqs.extend(d.wait_with_reason(
            &run.id,
            &stage.id,
            cloud::wait_reason(&run.id, &run.root, &stage.id, &why),
        )?);
        Ok(Some((seqs, d.spawn_cloud_launcher(&dir, &task))))
    })?;
    let Some((mut seqs, spawned)) = spawned else {
        return Ok(Vec::new());
    };
    tracing::info!(attempt = %attempt.id, branch = %cloud.branch, launcher = %dir.display(), "cloud start");
    let (outcome, screen) = match spawned {
        Err(error) => (
            failed(format!("claude --cloud did not start: {error}")),
            String::new(),
        ),
        Ok(pty) => {
            let launched = drive(pty, &dir, auto_trust, START_TIMEOUT);
            let outcome = match launched.trust_refused {
                Some(why) => failed(why),
                None => parse_start(&launched.screen, launched.exit),
            };
            (outcome, launched.screen)
        }
    };
    tracing::info!(attempt = %attempt.id, ?outcome, "cloud start ended");
    seqs.extend(started(d, outcome, &screen)?);
    Ok(seqs)
}

/// `name` made a folder name.
fn folder_name(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

impl Daemon {
    /// Where launcher clones live: `<data dir>/cloud-launch`, or a folder
    /// of this test daemon's worktree root for an in-memory journal.
    pub(crate) fn cloud_launch_root(&self) -> PathBuf {
        let root = match &self.data_dir {
            Some(dir) => dir.join("cloud-launch"),
            None if cfg!(test) || test_mode::active() => self
                .worktree_root
                .join("sambl-cloud-launch")
                .join(&self.instance_id),
            None => std::env::temp_dir()
                .join("sambl-cloud-launch")
                .join(&self.instance_id),
        };
        std::path::absolute(&root).unwrap_or(root)
    }

    /// The launcher clone of `repo` ("" = the root) of `run`'s workspace,
    /// kept between starts.
    pub(crate) fn cloud_launcher_dir(&self, run: &Run, repo: &str) -> PathBuf {
        let workspace = crate::roles::workspace_folder(&workspace_key(&run.root, &run.id));
        let repo = if repo.is_empty() {
            "root".to_string()
        } else {
            folder_name(repo)
        };
        self.cloud_launch_root().join(workspace).join(repo)
    }

    /// Whether `attempt_id` is a pushed cloud attempt whose session was
    /// never begun: the only kind a start may run for.
    fn cloud_start_due(&self, attempt_id: &str) -> Result<bool, DaemonError> {
        Ok(self.journal.attempt(attempt_id)?.is_some_and(|attempt| {
            attempt.status == AttemptStatus::Created
                && attempt.agent_id.is_none()
                && attempt
                    .cloud
                    .as_ref()
                    .is_some_and(|cloud| cloud.start_begun_at.is_none())
        }))
    }

    /// `claude --cloud "<task>"` in a ConPTY in `dir`, without the
    /// `SAMBL_*`/`CLAUDE*`/`ANTHROPIC*` variables; in test mode only the
    /// fake (the guard panics on a real Claude Code).
    fn spawn_cloud_launcher(
        &mut self,
        dir: &Path,
        task: &str,
    ) -> Result<sambl_natives::pty::RealPty, String> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let binary = match test_mode::fake_launch("claude") {
            Some(fake) => fake,
            None => sambl_harness_claude::resolve_executable(
                &path,
                std::env::var_os("SAMBL_CLAUDE_BIN").as_deref(),
            )?
            .to_string_lossy()
            .into_owned(),
        };
        let args = ["--cloud", task];
        test_mode::guard(&binary, &args, &path, Some(dir));
        if test_mode::active() && self.reaper.is_none() {
            self.reaper = Some(
                sambl_natives::job::ReapJob::new()
                    .map_err(|error| format!("test process job: {error}"))?,
            );
        }
        let budget = self.memory_budget().map_err(|error| error.to_string())?;
        let dropped = dropped_env();
        let dropped: Vec<&str> = dropped.iter().map(String::as_str).collect();
        let dir = dir.to_string_lossy();
        sambl_natives::pty::RealPty::spawn_in(
            &binary,
            &args,
            Some(&dir),
            COLS,
            ROWS,
            &[],
            &dropped,
            sambl_natives::pty::SpawnJobs {
                budget: budget.as_deref(),
                reap: self.reaper.as_ref(),
                memory: None,
            },
        )
        .map_err(|error| format!("spawn {binary}: {error}"))
    }

    /// Record what the start of `attempt_id` came to, unless the attempt
    /// ended meanwhile.
    pub(crate) fn record_cloud_start(
        &mut self,
        attempt_id: &str,
        stage: &Stage,
        outcome: StartOutcome,
        screen: Vec<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(attempt) = self.journal.attempt(attempt_id)?.filter(|attempt| {
            attempt.status == AttemptStatus::Created && attempt.agent_id.is_none()
        }) else {
            tracing::warn!(
                attempt = attempt_id,
                ?outcome,
                "cloud start ended after its attempt did; not recorded"
            );
            return Ok(Vec::new());
        };
        let Some(cloud) = attempt.cloud.clone() else {
            return Ok(Vec::new());
        };
        let mut seqs = self.clear_cloud_start_items(&attempt)?;
        match outcome {
            StartOutcome::Started { session, url, .. } => {
                seqs.extend(self.cloud_running(&attempt, stage, &cloud, Some((session, url)))?);
            }
            StartOutcome::Unconfirmed { why } => {
                seqs.extend(self.cloud_running(&attempt, stage, &cloud, None)?);
                seqs.extend(self.raise_unconfirmed(&attempt, stage, &cloud, &why, screen)?);
            }
            StartOutcome::Failed { line, app_missing } if !app_missing && is_usage_limit(&line) => {
                seqs.extend(self.hold_cloud_start(&attempt, stage, &line, screen)?);
            }
            StartOutcome::Failed { line, app_missing } => {
                let reason = if app_missing {
                    format!(
                        "cloud start failed: {line} (the Claude GitHub App is not installed on {}: install it at {APP_URL})",
                        cloud.origin
                    )
                } else {
                    format!("cloud start failed: {line}")
                };
                seqs.extend(self.fail_unlaunched(
                    &attempt.run_id,
                    attempt.id.clone(),
                    stage,
                    reason,
                )?);
                let locally = format!(
                    "sambl plan edit --run {} --stage {} --runs-on local",
                    attempt.run_id.0, stage.id.0
                );
                let label = if app_missing {
                    format!(
                        "Cloud start of '{}' failed: the Claude GitHub App is not installed on {} (\"{line}\"). Install it at {APP_URL} (Only select repositories, pick this repo), then retry the step; or run it locally: {locally}. Sambl does not retry a cloud start on its own.",
                        stage.title, cloud.origin
                    )
                } else {
                    format!(
                        "Cloud start of '{}' failed: {line}. Sambl does not retry a cloud start on its own (each try may spend usage): retry the step, or run it locally: {locally}.",
                        stage.title
                    )
                };
                seqs.push(self.journal.append(&Event::AttentionUpserted {
                    item: AttentionItem {
                        id: format!("{ATTENTION_START_FAILED}:{}", attempt.id),
                        label,
                        run_id: Some(attempt.run_id.clone()),
                        kind: Some(ATTENTION_START_FAILED.into()),
                        stage_id: Some(stage.id.clone()),
                        attempt_id: Some(attempt.id.clone()),
                        screen_lines: screen,
                        ..Default::default()
                    },
                })?);
            }
        }
        Ok(seqs)
    }

    /// A start the account's usage limit refused: the attempt waits with
    /// the line, and the user starts it again or runs the step locally.
    fn hold_cloud_start(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
        line: &str,
        screen: Vec<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        tracing::warn!(attempt = %attempt.id, line, "cloud start hit a usage limit; waiting");
        let mut seqs = vec![self.journal.append(&Event::CloudStartHeld {
            attempt_id: attempt.id.clone(),
            reason: Some(line.to_string()),
        })?];
        let why = format!(
            "usage limit: {line}; start it again with sambl plan cloud-start --run {} --attempt {} once usage is back",
            attempt.run_id.0,
            attempt.id
        );
        seqs.extend(self.wait_with_reason(
            &attempt.run_id,
            &stage.id,
            cloud::wait_reason(
                &attempt.run_id,
                &self.run_of(&attempt.run_id)?.root,
                &stage.id,
                &why,
            ),
        )?);
        let label = format!(
            "Cloud start of '{}' hit the usage limit: {line}. Sambl does not start it again on its own: start it in the cloud again once usage is back, or run it locally.",
            stage.title
        );
        seqs.push(self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: format!("{}:{}", sambl_wire::ATTENTION_CLOUD_USAGE_LIMIT, attempt.id),
                label,
                run_id: Some(attempt.run_id.clone()),
                kind: Some(sambl_wire::ATTENTION_CLOUD_USAGE_LIMIT.into()),
                stage_id: Some(stage.id.clone()),
                attempt_id: Some(attempt.id.clone()),
                screen_lines: screen,
                ..Default::default()
            },
        })?);
        Ok(seqs)
    }

    /// The attempt runs in the cloud: `CloudAttemptStarted`, its stage
    /// running. `session`: the id and URL, when known.
    fn cloud_running(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
        cloud: &CloudAttempt,
        session: Option<(String, String)>,
    ) -> Result<Vec<u64>, DaemonError> {
        let (session, url) = session.unzip();
        tracing::info!(attempt = %attempt.id, session = ?session, "cloud attempt running");
        let stage = self.stage_for_run(&attempt.run_id, &stage.id)?;
        Ok(self.journal.append_all(&[
            Event::CloudAttemptStarted {
                attempt_id: attempt.id.clone(),
                session,
                url,
                branches: vec![
                    cloud.branch.clone(),
                    cloud.result_branch.clone(),
                    cloud.status_branch.clone(),
                ],
                started_at: Self::now_millis().to_string(),
            },
            Event::StageUpdated {
                run_id: attempt.run_id.clone(),
                stage_id: stage.id.clone(),
                status: StageStatus::Running,
                progress: stage.progress,
                done_items: stage.done_items,
                total_items: stage.total_items,
            },
        ])?)
    }

    fn raise_unconfirmed(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
        cloud: &CloudAttempt,
        why: &str,
        screen: Vec<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let label = format!(
            "Cloud start of '{}' is unconfirmed: {why}. Sambl does not start it again, as a session may exist: look for it on https://claude.ai/code; its status branch {} will name it.",
            stage.title, cloud.status_branch
        );
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: format!("{ATTENTION_START_UNCONFIRMED}:{}", attempt.id),
                label,
                run_id: Some(attempt.run_id.clone()),
                kind: Some(ATTENTION_START_UNCONFIRMED.into()),
                stage_id: Some(stage.id.clone()),
                attempt_id: Some(attempt.id.clone()),
                screen_lines: screen,
                ..Default::default()
            },
        })?])
    }

    /// Start items of earlier attempts of the stage: a new start answers them.
    fn clear_cloud_start_items(&mut self, attempt: &StageAttempt) -> Result<Vec<u64>, DaemonError> {
        let stale: Vec<String> = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| {
                matches!(
                    item.kind.as_deref(),
                    Some(ATTENTION_START_FAILED | ATTENTION_START_UNCONFIRMED)
                ) && item.run_id.as_ref() == Some(&attempt.run_id)
                    && item.stage_id.as_ref() == Some(&attempt.stage_id)
            })
            .map(|item| item.id)
            .collect();
        let mut seqs = Vec::new();
        for id in stale {
            seqs.extend(self.clear_attention(&id)?);
        }
        Ok(seqs)
    }

    /// Restart recovery of an agentless active `attempt`: a cloud attempt
    /// running in the cloud keeps running (its stage too), and one whose
    /// start was begun but not recorded is never started again: it runs,
    /// its session unconfirmed. `false` for every other attempt.
    pub(crate) fn recover_cloud_attempt(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
    ) -> Result<bool, DaemonError> {
        let Some(cloud) = attempt.cloud.as_ref() else {
            return Ok(false);
        };
        if matches!(stage.status, StageStatus::Done | StageStatus::Skipped) {
            return Ok(false);
        }
        if attempt.status == AttemptStatus::Running {
            return Ok(true);
        }
        // Not begun, or held by a usage limit: it waits as before.
        if cloud.start_begun_at.is_none() || cloud.start_held.is_some() {
            return Ok(false);
        }
        tracing::warn!(attempt = %attempt.id, "cloud start interrupted by a restart; not started again");
        self.cloud_running(attempt, stage, cloud, None)?;
        self.raise_unconfirmed(
            attempt,
            stage,
            cloud,
            "the daemon restarted while claude --cloud ran",
            Vec::new(),
        )?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spikes_start_lines_name_the_session() {
        let screen = "\n  Created cloud session: Cloud VM infrastructure spike\n  View: https://claude.ai/code/session_01AbCdEfGhIjKlMnOpQrStUv?from=cli&m=0\n  Resume with: claude --teleport session_01AbCdEfGhIjKlMnOpQrStUv\n";
        assert_eq!(
            parse_start(screen, Some(0)),
            StartOutcome::Started {
                session: "session_01AbCdEfGhIjKlMnOpQrStUv".into(),
                url: "https://claude.ai/code/session_01AbCdEfGhIjKlMnOpQrStUv".into(),
                title: Some("Cloud VM infrastructure spike".into()),
            }
        );
    }

    #[test]
    fn usage_limit_lines_are_told_from_broken_starts() {
        for line in [
            "Error: You have reached your limit for cloud sessions.",
            "Error: Claude usage limit reached. Your limit resets at 5pm.",
            "Error: 429 Too Many Requests",
            "Error: Rate limit exceeded",
        ] {
            assert!(is_usage_limit(line), "{line}");
        }
        for line in [
            "Error: Repo is too large to teleport.",
            "Error: Could not create the cloud environment.",
            "claude --cloud exited 1 without a session",
        ] {
            assert!(!is_usage_limit(line), "{line}");
        }
    }

    #[test]
    fn error_lines_and_exits_fail_a_start() {
        let app = "Error: Repo is too large to teleport. Please set up GitHub on https://claude.ai/code\n";
        assert_eq!(
            parse_start(app, Some(1)),
            StartOutcome::Failed {
                line: app.trim().into(),
                app_missing: true
            }
        );
        // A wrapped error line is read whole.
        let wrapped = "Error: --cloud requires an interactive terminal.\nNon-interactive invocations run locally.\n\nmore";
        assert_eq!(
            parse_start(wrapped, Some(1)),
            StartOutcome::Failed {
                line: "Error: --cloud requires an interactive terminal. Non-interactive invocations run locally.".into(),
                app_missing: false
            }
        );
        assert_eq!(
            parse_start("something else", Some(3)),
            StartOutcome::Failed {
                line: "claude --cloud exited 3 without a session".into(),
                app_missing: false
            }
        );
        assert!(matches!(
            parse_start("", Some(0)),
            StartOutcome::Unconfirmed { .. }
        ));
        assert!(matches!(
            parse_start("", None),
            StartOutcome::Unconfirmed { .. }
        ));
        // A View line that names no session is no start.
        assert!(matches!(
            parse_start("View: http://example.com/x", Some(0)),
            StartOutcome::Unconfirmed { .. }
        ));
    }
}
