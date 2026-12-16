//! Production work on the user's go (ADR-008 amendment of 2026-11-21,
//! part 5; approved by the user in brief-316917 on 2026-11-22).
//!
//! **Config.** Per workspace (`WorkspaceSettings::production`): the repos a
//! release pushes to (release branch, order) and named commands (`read`
//! checks, `pre-push`, `deploy`, `post-push`). Only the user edits it: any
//! agent is refused, as for `role revert`. A command the lint reads as a
//! write (`prod_write_findings`) needs the user's `confirm_write`. Sambl
//! stores no credentials: commands use what they find (the gh login, the
//! user's environment).
//!
//! **Read checks.** `ProdCheckRun` runs a named `read` command as a daemon
//! job: no checkout (the workspace root or its repo), its time limit, the
//! output in a log under the data folder ([`Daemon::prod_logs_dir`]), never
//! in the journal or a snapshot; the answer carries the log's tail masked
//! with the knowledge secret scan. The user, the workspace's roles and its
//! plans' orchestrators may; workers, unknown names and ad-hoc commands
//! are refused. Every run journals `ProdCommandRan`.
//!
//! **Release by SHA.** `ReleaseProposeSha` (the user, the Coordinator or a
//! release plan's orchestrator) fetches each pinned repo's release branch
//! and raises one release brief (kind `release`, so only the user answers
//! it) listing, per repo in config order, `origin/<branch>` old..new, the
//! fast-forward check, the pre-push commands with their last results, the
//! deploy commands, what the push triggers and the post-push commands. Its
//! Push action is `ReleasePushSha`, refused on its own; on the user's Push
//! [`push_sha`] runs, per repo in order: fetch, refuse unless the SHA is a
//! fast-forward, the pre-push commands, `git push origin
//! <sha>:refs/heads/<branch>` (never `+`, never `--force`:
//! [`push_args`]), the deploy commands, the post-push commands. Release-wide
//! commands (no repo) run before the first repo and after the last. It
//! stops at the first failure and reports what was and was not done; there
//! is no rollback. Only a release that ran to the end records its repos'
//! last release (`ReleaseRecorded`, the tree read off the lock). Git and
//! commands run off the daemon lock, under the Git operations lock like
//! `ReleasePush`.

use crate::credential_holds::{self, GitJob};
use crate::multirepo::{join_rel, normalize_repo};
use crate::prepare::Access;
use crate::release::{git, push_command, rev, same_push, short, tree_of, NETWORK_TIMEOUT};
use crate::role_panes::role_run_id;
use crate::worktrees::{git_timed, NetworkGitError};
use crate::{deploy, setup, Daemon, DaemonError};
use sambl_wire::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// How much of a run's output its answer carries (the log has it all).
const OUTPUT_CHARS: usize = 4000;
/// Commits a release brief lists per repo.
const BRIEF_COMMITS: usize = 20;
/// A pinned repo of a release by SHA: its config, its folder, the SHA.
type ShaTarget = (ProdRepo, PathBuf, String);

fn refuse(message: impl Into<String>) -> DaemonError {
    DaemonError::Rejected(message.into())
}

/// Who asks for production work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProdCaller {
    User,
    /// A role of the workspace (its pane's agent).
    Role {
        agent: String,
        role_id: String,
    },
    /// An orchestrator of a plan of the workspace.
    Orchestrator {
        agent: String,
        run_id: RunId,
    },
}

impl ProdCaller {
    fn by(&self) -> String {
        match self {
            ProdCaller::User => "user".into(),
            ProdCaller::Role { agent, .. } | ProdCaller::Orchestrator { agent, .. } => {
                agent.clone()
            }
        }
    }

    fn label(&self) -> String {
        match self {
            ProdCaller::User => "the user".into(),
            ProdCaller::Role { role_id, .. } => role_id.clone(),
            ProdCaller::Orchestrator { run_id, .. } => format!("the orchestrator of {}", run_id.0),
        }
    }
}

fn agent_of(by: Option<&str>) -> Option<&str> {
    by.map(str::trim)
        .filter(|by| !by.is_empty() && *by != "user")
}

/// Why `by` may not change the production config, or `None` (the user).
pub(crate) fn config_refusal(by: Option<&str>) -> Option<String> {
    agent_of(by).map(|agent| {
        format!(
            "only the user changes the production config (agent {agent}); ask the user: they run sambl workspace prod in their own shell or the UI"
        )
    })
}

/// Whether `name` is a branch name a release may push to: no option, no
/// `+`, no refspec or revision syntax.
pub(crate) fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '+', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("@{")
        && !name.starts_with("refs/")
        && name.chars().all(|c| {
            !c.is_whitespace()
                && !c.is_control()
                && !matches!(c, ':' | '~' | '^' | '?' | '*' | '[' | '\\' | '+')
        })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= PROD_NAME_MAX
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn is_full_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The arguments of a release push: `push origin <sha>:refs/heads/<branch>`.
/// Never `+`, never `--force`: refused unless `sha` is a full SHA and
/// `branch` a plain branch name.
pub(crate) fn push_args(sha: &str, branch: &str) -> Result<Vec<String>, String> {
    if !is_full_sha(sha) {
        return Err(format!("{sha:?} is not a full commit SHA"));
    }
    if !valid_branch(branch) {
        return Err(format!("{branch:?} is not a plain branch name"));
    }
    Ok(vec![
        "push".into(),
        "origin".into(),
        format!("{}:refs/heads/{branch}", sha.to_ascii_lowercase()),
    ])
}

/// Whether `ancestor` is an ancestor of `sha` in `dir` (a fast-forward).
fn is_ancestor(dir: &Path, ancestor: &str, sha: &str) -> Result<bool, String> {
    let out = crate::worktrees::git_command()
        .arg("-C")
        .arg(dir)
        .args(["merge-base", "--is-ancestor", ancestor, sha])
        .output()
        .map_err(|error| format!("spawn git: {error}"))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

/// Fetch `origin <branch>`; a remote without that branch is no error.
fn fetch(dir: &Path, branch: &str) -> Result<(), NetworkGitError> {
    match git_timed(dir, &["fetch", "origin", branch], NETWORK_TIMEOUT) {
        Ok(_) => Ok(()),
        Err(error) if error.detail.contains("couldn't find remote ref") => Ok(()),
        Err(error) => {
            Err(error.map_detail(|detail| format!("git fetch origin {branch} failed: {detail}")))
        }
    }
}

/// `text` with every line the knowledge secret scan flags replaced.
pub(crate) fn mask_secrets(text: &str) -> String {
    text.lines()
        .map(|line| {
            let found = crate::knowledge::secret_findings(line);
            if found.is_empty() {
                line.to_string()
            } else {
                format!("[line hidden: looks like a {}]", found.join(", "))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn repo_label(repo: &str) -> &str {
    if repo.is_empty() {
        "the repo"
    } else {
        repo
    }
}

/// One named command to run, off the lock.
pub(crate) struct ProdJob {
    workspace_id: String,
    check: ProdCheck,
    dir: PathBuf,
    by: String,
    brief_id: Option<String>,
    log: PathBuf,
    started_at: u64,
}

impl ProdJob {
    /// Run it until it exits or its time limit passes. Blocking.
    pub(crate) fn run(&self) -> ProdRun {
        let job = setup::SetupJob {
            attempt_id: format!("prod-{}", self.check.name),
            repo: self.check.repo.clone().unwrap_or_default(),
            command: self.check.command.clone(),
            dir: self.dir.clone(),
            timeout: Duration::from_secs(u64::from(self.check.timeout_secs.max(1))),
            log_path: self.log.clone(),
            lockfile_key: None,
            started_at: self.started_at,
            budget: None,
            memory: None,
            awake: crate::awake::AwakeClock::system(),
        };
        let ran = if self.dir.is_dir() {
            setup::run(&job, &AtomicBool::new(false))
        } else {
            setup::SetupRun {
                duration: Duration::ZERO,
                result: Err(format!("{} is gone", self.dir.display())),
                tail: String::new(),
                exit_code: None,
                peak: None,
            }
        };
        ProdRun {
            workspace_id: self.workspace_id.clone(),
            name: self.check.name.clone(),
            command: self.check.command.clone(),
            when: self.check.when,
            repo: self.check.repo.clone(),
            by: self.by.clone(),
            brief_id: self.brief_id.clone(),
            at: self.started_at.to_string(),
            exit_code: ran.exit_code,
            duration_ms: ran.duration.as_millis() as u64,
            log: self.log.to_string_lossy().into_owned(),
            error: ran.result.err(),
        }
    }
}

/// The masked end of `run`'s log.
pub(crate) fn masked_output(run: &ProdRun) -> String {
    mask_secrets(&setup::tail_chars(Path::new(&run.log), OUTPUT_CHARS))
}

fn outcome(run: &ProdRun) -> String {
    match (&run.error, run.exit_code) {
        (None, _) => "passed".into(),
        (Some(error), _) => error.clone(),
    }
}

// -- Stepwise commands --------------------------------------------------------

/// `ProdCheckRun`: the named read command, run off the lock and journaled.
/// Answers the run and its masked output.
pub(crate) fn run_check<A: Access>(
    d: &mut A,
    workspace_id: &str,
    name: &str,
    by: Option<&str>,
) -> Result<(ProdRun, String, Vec<u64>), DaemonError> {
    let job = d.with(|d| d.prod_check_job(workspace_id, name, by))?;
    tracing::info!(workspace = workspace_id, name, by = %job.by, "running a production check");
    let run = job.run();
    let seqs = d.with(|d| d.prod_ran(&run))?;
    let output = masked_output(&run);
    Ok((run, output, seqs))
}

/// What a release brief by SHA shows of one repo, read off the lock.
#[derive(Debug, Clone)]
pub(crate) struct ShaPlan {
    repo: ProdRepo,
    sha: String,
    from: String,
    commits: Vec<PreviewCommit>,
    ahead: u32,
    triggers: Vec<PushTrigger>,
}

/// `ReleaseProposeSha`: a release brief pushing pinned SHAs, for the user.
pub(crate) fn propose_sha<A: Access>(
    d: &mut A,
    workspace_id: &str,
    pins: &[ReleasePin],
    by: Option<&str>,
) -> Result<(Vec<String>, Vec<u64>), DaemonError> {
    let (caller, targets) = d.with(|d| d.release_sha_targets(workspace_id, pins, by))?;
    let mut plans = Vec::new();
    let mut why_not = Vec::new();
    for (repo, dir, pin) in targets {
        match read_sha_plan(&repo, &dir, &pin) {
            Ok(plan) => plans.push(plan),
            Err(why) => why_not.push(format!("{}: {why}", repo_label(&repo.repo))),
        }
    }
    if !why_not.is_empty() {
        return Err(refuse(format!(
            "no release proposed: {}",
            why_not.join("; ")
        )));
    }
    d.with(|d| d.raise_sha_release_brief(workspace_id, &plans, &caller))
}

fn read_sha_plan(repo: &ProdRepo, dir: &Path, pin: &str) -> Result<ShaPlan, String> {
    if !dir.is_dir() {
        return Err(format!("{} is gone", dir.display()));
    }
    let branch = &repo.release_branch;
    let sha = rev(dir, pin).ok_or_else(|| format!("no commit {pin} in the repo"))?;
    git(dir, &["remote", "get-url", "origin"])
        .map_err(|_| "the repo has no remote named origin".to_string())?;
    fetch(dir, branch)?;
    let from = rev(dir, &format!("refs/remotes/origin/{branch}")).unwrap_or_default();
    if from == sha {
        return Err(format!("origin/{branch} is at {} already", short(&sha)));
    }
    if !from.is_empty() && !is_ancestor(dir, &from, &sha)? {
        return Err(format!(
            "{} is not a fast-forward of origin/{branch} ({}): a release never forces; build the release on top of origin/{branch}",
            short(&sha),
            short(&from)
        ));
    }
    let range = if from.is_empty() {
        sha.clone()
    } else {
        format!("{from}..{sha}")
    };
    let ahead = git(dir, &["rev-list", "--count", &range])
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0);
    let max = format!("--max-count={BRIEF_COMMITS}");
    let commits = git(dir, &["log", &max, "--format=%H%x09%s", &range])
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (sha, subject) = line.split_once('\t')?;
            Some(PreviewCommit {
                sha: sha.to_string(),
                subject: subject.to_string(),
            })
        })
        .collect();
    let triggers = deploy::push_triggers(dir, &sha, branch)
        .into_iter()
        .map(|triggered| triggered.trigger)
        .collect();
    Ok(ShaPlan {
        repo: repo.clone(),
        sha,
        from,
        commits,
        ahead,
        triggers,
    })
}

/// What a release by SHA did, for its report.
#[derive(Debug, Default)]
struct Report {
    done: Vec<String>,
    failure: Option<String>,
    seqs: Vec<u64>,
    /// Each repo pushed: its step, `origin/<branch>` before and the tree
    /// of its SHA.
    pushed: Vec<(ReleaseShaStep, String, Option<String>)>,
}

/// One part of a release by SHA, in the order it runs.
enum Part {
    Command(ProdJob),
    Push { step: ReleaseShaStep, dir: PathBuf },
}

impl Part {
    fn describe(&self) -> String {
        match self {
            Part::Command(job) => format!(
                "{} `{}` ({})",
                job.check.when.as_str(),
                job.check.name,
                job.check.repo.as_deref().map_or("release-wide", repo_label)
            ),
            Part::Push { step, .. } => format!(
                "push {} to {} of {}",
                short(&step.sha),
                step.release_branch,
                repo_label(&step.repo)
            ),
        }
    }
}

/// `ReleasePushSha`, as the user's Push answer to its open release brief.
pub(crate) fn push_sha<A: Access>(
    d: &mut A,
    workspace_id: &str,
    steps: &[ReleaseShaStep],
) -> Result<Vec<u64>, DaemonError> {
    let (brief, parts) = d.with(|d| d.release_sha_parts(workspace_id, steps))?;
    tracing::info!(brief = %brief.id, workspace = workspace_id, repos = steps.len(), "pushing a release by SHA");
    let mut report = Report::default();
    let mut left: Vec<String> = Vec::new();
    for part in parts {
        if report.failure.is_some() {
            left.push(part.describe());
            continue;
        }
        let what = part.describe();
        match part {
            Part::Command(job) => {
                let run = job.run();
                match d.with(|d| d.prod_ran(&run)) {
                    Ok(seqs) => report.seqs.extend(seqs),
                    Err(error) => tracing::warn!(%error, "production run not journaled"),
                }
                if run.passed() {
                    report.done.push(format!("{what}: passed"));
                } else {
                    report.failure = Some(format!(
                        "{what} failed: {} (log {})",
                        outcome(&run),
                        run.log
                    ));
                }
            }
            Part::Push { step, dir } => match push_step(&step, &dir).inspect_err(|error| {
                // A credential failure raises (or joins) the workspace's
                // credentials brief; the user's Push is its own retry.
                let label = format!("release push of {}", repo_label(&step.repo));
                let job = GitJob::of_workspace(workspace_id, label);
                if let Err(noted) =
                    credential_holds::note(d, &job, &dir, &Err::<(), _>(error.clone()))
                        .map(|seqs| report.seqs.extend(seqs))
                {
                    tracing::warn!(error = %noted, "credentials brief not raised");
                }
            }) {
                Ok(from) => {
                    report.done.push(format!(
                        "pushed {} of {}: {}..{}",
                        step.release_branch,
                        repo_label(&step.repo),
                        if from.is_empty() { "new" } else { short(&from) },
                        short(&step.sha)
                    ));
                    match d.with(|d| d.release_sha_pushed(workspace_id, &brief, &step, &from)) {
                        Ok(seqs) => report.seqs.extend(seqs),
                        Err(error) => tracing::warn!(%error, "release push not journaled"),
                    }
                    let tree = tree_of(&dir, &step.sha);
                    report.pushed.push((step, from, tree));
                }
                Err(why) => report.failure = Some(format!("{what}: {why}")),
            },
        }
    }
    d.with(|d| d.release_sha_done(workspace_id, &brief, report, &left))
}

/// Fetch, check the fast-forward and push one repo. Answers
/// `origin/<branch>` before the push.
fn push_step(step: &ReleaseShaStep, dir: &Path) -> Result<String, NetworkGitError> {
    let args = push_args(&step.sha, &step.release_branch)
        .map_err(|error| NetworkGitError::other(dir, error))?;
    fetch(dir, &step.release_branch)?;
    push_checked(step, dir, &args)
}

/// [`push_step`] past its fetch.
fn push_checked(
    step: &ReleaseShaStep,
    dir: &Path,
    args: &[String],
) -> Result<String, NetworkGitError> {
    let branch = &step.release_branch;
    let refused = |why: String| NetworkGitError::other(dir, why);
    let current = rev(dir, &format!("refs/remotes/origin/{branch}")).unwrap_or_default();
    if current.is_empty() && !step.from.is_empty() {
        return Err(refused(format!(
            "origin/{branch} is gone since the brief (it was at {})",
            short(&step.from)
        )));
    }
    if current.eq_ignore_ascii_case(&step.sha) {
        return Err(refused(format!(
            "origin/{branch} is at {} already: nothing pushed",
            short(&step.sha)
        )));
    }
    if !current.is_empty() && !is_ancestor(dir, &current, &step.sha).map_err(refused)? {
        return Err(refused(format!(
            "not a fast-forward: origin/{branch} is at {}, which {} does not contain; never forced",
            short(&current),
            short(&step.sha)
        )));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git_timed(dir, &args, NETWORK_TIMEOUT)
        .map(|_| current)
        .map_err(|error| error.map_detail(|detail| format!("git push failed: {detail}")))
}

// -- Daemon -------------------------------------------------------------------

impl Daemon {
    /// Where production command logs go: under the data folder.
    pub(crate) fn prod_logs_dir(&self) -> PathBuf {
        let root = match &self.data_dir {
            Some(dir) => dir.join("prod-logs"),
            None => self
                .worktree_root
                .join("sambl-prod-logs")
                .join(&self.instance_id),
        };
        std::path::absolute(&root).unwrap_or(root)
    }

    fn workspace_known(&self, workspace_id: &str) -> Result<(), DaemonError> {
        if self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            Ok(())
        } else {
            Err(refuse(format!("unknown workspace {workspace_id}")))
        }
    }

    /// The production config of `workspace_id` (empty when none).
    pub(crate) fn production_config(&self, workspace_id: &str) -> ProductionConfig {
        self.settings_of_workspace(workspace_id)
            .map(|settings| settings.production)
            .unwrap_or_default()
    }

    fn save_production(
        &mut self,
        workspace_id: &str,
        change: impl FnOnce(&mut ProductionConfig) -> Result<(), DaemonError>,
    ) -> Result<Vec<u64>, DaemonError> {
        self.workspace_known(workspace_id)?;
        let mut settings = self.settings_of_workspace(workspace_id)?;
        change(&mut settings.production)?;
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }

    /// `WorkspaceProdSet`: a repo's release branch and order, or (empty
    /// branch) its removal. The user's only.
    pub(crate) fn prod_set_repo(
        &mut self,
        workspace_id: &str,
        repo: &str,
        release_branch: &str,
        order: Option<u32>,
        by: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(why) = config_refusal(by) {
            return Err(refuse(why));
        }
        let repo = checked_repo(repo)?;
        let branch = release_branch.trim().to_string();
        if !branch.is_empty() && !valid_branch(&branch) {
            return Err(refuse(format!(
                "{branch:?} is not a plain branch name (no +, :, refs/ or options)"
            )));
        }
        self.save_production(workspace_id, |config| {
            if branch.is_empty() {
                if config.repo(&repo).is_none() {
                    return Err(refuse(format!(
                        "{} has no production config",
                        repo_label(&repo)
                    )));
                }
                config.repos.retain(|candidate| candidate.repo != repo);
                return Ok(());
            }
            let next = config.repos.iter().map(|r| r.order + 1).max().unwrap_or(1);
            match config
                .repos
                .iter_mut()
                .find(|candidate| candidate.repo == repo)
            {
                Some(existing) => {
                    existing.release_branch = branch;
                    if let Some(order) = order {
                        existing.order = order;
                    }
                }
                None => config.repos.push(ProdRepo {
                    repo,
                    release_branch: branch,
                    order: order.unwrap_or(next),
                }),
            }
            Ok(())
        })
    }

    /// `WorkspaceProdCheckAdd`: add or replace a named command. The user's
    /// only; a command the lint reads as a write needs `confirm_write`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prod_add_check(
        &mut self,
        workspace_id: &str,
        name: &str,
        command: &str,
        when: ProdWhen,
        repo: Option<&str>,
        timeout_secs: Option<u32>,
        confirm_write: bool,
        by: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(why) = config_refusal(by) {
            return Err(refuse(why));
        }
        let name = name.trim();
        if !valid_name(name) {
            return Err(refuse(format!(
                "{name:?}: a name is 1 to {PROD_NAME_MAX} letters, digits, '-', '_' or '.'"
            )));
        }
        let command = command.trim();
        if command.is_empty() {
            return Err(refuse("the command is empty"));
        }
        if command.contains(['\n', '\r']) {
            return Err(refuse("the command must be a single line"));
        }
        if command.chars().count() > PROD_COMMAND_MAX {
            return Err(refuse(format!(
                "the command is longer than {PROD_COMMAND_MAX} characters"
            )));
        }
        let findings = prod_write_findings(command);
        if !findings.is_empty() && !confirm_write {
            return Err(refuse(format!(
                "`{command}` looks like a write ({}): add it with --confirm-write only if it is meant to change production",
                findings.join(", ")
            )));
        }
        let secrets = crate::knowledge::secret_findings(command);
        if !secrets.is_empty() {
            return Err(refuse(format!(
                "the command holds what looks like a {}: Sambl never stores credentials; let the command read them where they live (the gh login, the user's environment)",
                secrets.join(", ")
            )));
        }
        let timeout_secs = timeout_secs.unwrap_or(PROD_TIMEOUT_DEFAULT_SECS);
        if timeout_secs == 0 || timeout_secs > PROD_TIMEOUT_MAX_SECS {
            return Err(refuse(format!(
                "the time limit must be 1 s to {} h",
                PROD_TIMEOUT_MAX_SECS / 3600
            )));
        }
        let repo = repo.map(checked_repo).transpose()?;
        let check = ProdCheck {
            name: name.to_string(),
            command: command.to_string(),
            when,
            repo,
            timeout_secs,
            write_confirmed: !findings.is_empty(),
            added_at: self.now().to_string(),
        };
        self.save_production(workspace_id, |config| {
            match config.checks.iter_mut().find(|c| c.name == check.name) {
                Some(existing) => *existing = check,
                None => config.checks.push(check),
            }
            Ok(())
        })
    }

    /// `WorkspaceProdCheckRemove`. The user's only.
    pub(crate) fn prod_remove_check(
        &mut self,
        workspace_id: &str,
        name: &str,
        by: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(why) = config_refusal(by) {
            return Err(refuse(why));
        }
        let name = name.trim().to_string();
        self.save_production(workspace_id, |config| {
            if config.check(&name).is_none() {
                return Err(refuse(format!("no production command named {name:?}")));
            }
            config.checks.retain(|check| check.name != name);
            Ok(())
        })
    }

    /// `WorkspaceProdShow`.
    pub(crate) fn prod_show(&self, workspace_id: &str) -> Result<ProdShow, DaemonError> {
        let config = self.production_config(workspace_id);
        let runs = self.journal.prod_runs()?;
        let last_runs = config
            .checks
            .iter()
            .filter_map(|check| {
                runs.iter()
                    .rfind(|run| run.workspace_id == workspace_id && run.name == check.name)
                    .cloned()
            })
            .collect();
        Ok(ProdShow {
            workspace_id: workspace_id.to_string(),
            config,
            last_runs,
        })
    }

    /// `ProdLog`.
    pub(crate) fn prod_log(&self, workspace_id: Option<&str>) -> Result<ProdLog, DaemonError> {
        let keep = |id: &str| workspace_id.is_none_or(|wanted| wanted == id);
        Ok(ProdLog {
            runs: self
                .journal
                .prod_runs()?
                .into_iter()
                .filter(|run| keep(&run.workspace_id))
                .collect(),
            pushes: self
                .journal
                .release_pushes()?
                .into_iter()
                .filter(|push| keep(&push.workspace_id))
                .collect(),
        })
    }

    /// Who asks for production work in `workspace_id`: the user, one of
    /// its roles, or an orchestrator of one of its plans. Workers and
    /// anyone else are refused.
    pub(crate) fn prod_caller(
        &self,
        workspace_id: &str,
        by: Option<&str>,
    ) -> Result<ProdCaller, DaemonError> {
        let Some(agent) = agent_of(by) else {
            return Ok(ProdCaller::User);
        };
        if let Some(role) = self.role_of_agent(agent) {
            if role.workspace_id != workspace_id {
                return Err(refuse(format!(
                    "{} does production work in its own workspace only",
                    role.id
                )));
            }
            return Ok(ProdCaller::Role {
                agent: agent.to_string(),
                role_id: role.id,
            });
        }
        let runs: Vec<RunId> = self
            .journal
            .agents()?
            .into_iter()
            .filter(|candidate| candidate.id.0 == agent)
            .map(|candidate| candidate.run_id)
            .collect();
        for run_id in runs {
            if self.is_orchestrator(&run_id, agent)? {
                if self.workspace_of_run(&run_id).as_deref() != Some(workspace_id) {
                    return Err(refuse(format!(
                        "the orchestrator of {} does production work in its own workspace only",
                        run_id.0
                    )));
                }
                return Ok(ProdCaller::Orchestrator {
                    agent: agent.to_string(),
                    run_id,
                });
            }
        }
        Err(refuse(format!(
            "agent {agent} may not do production work: only the user, the workspace's roles and its plans' orchestrators run production checks; workers never touch production (ask your orchestrator)"
        )))
    }

    fn prod_dir(&self, workspace_id: &str, repo: Option<&str>) -> Result<PathBuf, DaemonError> {
        let root = self.workspace_root(workspace_id);
        if root.is_empty() {
            return Err(refuse(format!("{workspace_id} has no root folder")));
        }
        Ok(match repo {
            Some(repo) => join_rel(Path::new(&root), repo),
            None => PathBuf::from(root),
        })
    }

    fn prod_job(
        &mut self,
        workspace_id: &str,
        check: &ProdCheck,
        by: String,
        brief_id: Option<String>,
    ) -> Result<ProdJob, DaemonError> {
        let dir = self.prod_dir(workspace_id, check.repo.as_deref())?;
        let started_at = self.now();
        let log = self
            .prod_logs_dir()
            .join(crate::roles::workspace_folder(workspace_id))
            .join(format!(
                "{started_at}-{}-{}.log",
                check.name,
                self.fresh_id("run")
            ));
        Ok(ProdJob {
            workspace_id: workspace_id.to_string(),
            check: check.clone(),
            dir,
            by,
            brief_id,
            log,
            started_at,
        })
    }

    /// What `ProdCheckRun` runs, once `by` may and the name is a `read`
    /// command of the workspace's config.
    fn prod_check_job(
        &mut self,
        workspace_id: &str,
        name: &str,
        by: Option<&str>,
    ) -> Result<ProdJob, DaemonError> {
        let caller = self.prod_caller(workspace_id, by)?;
        let config = self.production_config(workspace_id);
        let Some(check) = config.check(name.trim()).cloned() else {
            let reads: Vec<&str> = config
                .checks
                .iter()
                .filter(|check| check.when == ProdWhen::Read)
                .map(|check| check.name.as_str())
                .collect();
            return Err(refuse(format!(
                "no production check named {name:?} (named read checks: {}); only commands the user added run, never an ad-hoc one",
                if reads.is_empty() { "none".to_string() } else { reads.join(", ") }
            )));
        };
        if check.when != ProdWhen::Read {
            return Err(refuse(format!(
                "{} is a {} command: it runs only in a release the user pushes",
                check.name,
                check.when.as_str()
            )));
        }
        self.prod_job(workspace_id, &check, caller.by(), None)
    }

    /// Journal a finished run.
    pub(crate) fn prod_ran(&mut self, run: &ProdRun) -> Result<Vec<u64>, DaemonError> {
        let run = run.clone();
        tracing::info!(workspace = %run.workspace_id, name = %run.name, by = %run.by, exit = ?run.exit_code, error = ?run.error, "production command ran");
        Ok(vec![self.journal.append(&Event::ProdCommandRan {
            workspace_id: run.workspace_id,
            name: run.name,
            command: run.command,
            when: run.when,
            repo: run.repo,
            by: run.by,
            brief_id: run.brief_id,
            at: run.at,
            exit_code: run.exit_code,
            duration_ms: run.duration_ms,
            log: run.log,
            error: run.error,
        })?])
    }

    /// Who proposes a release by SHA: the user, the Coordinator, or the
    /// orchestrator of a release plan (`--preset release`) of the workspace.
    fn release_sha_proposer(
        &self,
        workspace_id: &str,
        by: Option<&str>,
    ) -> Result<ProdCaller, DaemonError> {
        let not_allowed = || {
            refuse(
                "a release by SHA is proposed by the user, the Coordinator or a release plan's orchestrator: tell the Coordinator (sambl message send --to coordinator --body '...')",
            )
        };
        let caller = self
            .prod_caller(workspace_id, by)
            .map_err(|_| not_allowed())?;
        match &caller {
            ProdCaller::User => Ok(caller),
            ProdCaller::Role { role_id, .. } if role_id == COORDINATOR_ROLE => Ok(caller),
            ProdCaller::Orchestrator { run_id, .. }
                if self
                    .run_by_id(run_id)
                    .is_some_and(|run| run.settings.testing == PlanPreset::Release.testing()) =>
            {
                Ok(caller)
            }
            _ => Err(not_allowed()),
        }
    }

    /// The pinned repos of a release by SHA, in config order, with their
    /// folders.
    fn release_sha_targets(
        &mut self,
        workspace_id: &str,
        pins: &[ReleasePin],
        by: Option<&str>,
    ) -> Result<(ProdCaller, Vec<ShaTarget>), DaemonError> {
        let caller = self.release_sha_proposer(workspace_id, by)?;
        if pins.is_empty() {
            return Err(refuse("name at least one --repo and --sha"));
        }
        let config = self.production_config(workspace_id);
        let mut seen: Vec<String> = Vec::new();
        let mut targets = Vec::new();
        for pin in pins {
            let repo = normalize_repo(&pin.repo);
            if seen.contains(&repo) {
                return Err(refuse(format!("{} is pinned twice", repo_label(&repo))));
            }
            seen.push(repo.clone());
            let Some(configured) = config.repo(&repo).cloned() else {
                return Err(refuse(format!(
                    "{} has no release branch: the user sets it with sambl workspace prod set --repo {} --release-branch <branch>",
                    repo_label(&repo),
                    if repo.is_empty() { "." } else { &repo }
                )));
            };
            let sha = pin.sha.trim().to_string();
            if sha.len() < 7 || sha.len() > 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(refuse(format!("{sha:?} is not a commit SHA")));
            }
            let dir = self.prod_dir(workspace_id, Some(&repo))?;
            targets.push((configured, dir, sha));
        }
        let order: Vec<String> = config
            .ordered_repos()
            .iter()
            .map(|repo| repo.repo.clone())
            .collect();
        targets.sort_by_key(|(repo, _, _)| order.iter().position(|r| *r == repo.repo));
        Ok((caller, targets))
    }

    fn last_run_line(&self, workspace_id: &str, check: &ProdCheck) -> String {
        let last = self.journal.prod_runs().ok().and_then(|runs| {
            runs.into_iter()
                .rfind(|run| run.workspace_id == workspace_id && run.name == check.name)
        });
        let last = match last {
            Some(run) if run.passed() => format!("last run passed ({})", run.at),
            Some(run) => format!("last run FAILED: {}", outcome(&run)),
            None => "never run".into(),
        };
        format!("- `{}`: `{}` ({last})\n", check.name, check.command)
    }

    fn commands_text(
        &self,
        workspace_id: &str,
        config: &ProductionConfig,
        when: ProdWhen,
        repo: Option<&str>,
        heading: &str,
    ) -> String {
        let commands = config.commands(when, repo);
        if commands.is_empty() {
            return format!("{heading}: none\n");
        }
        let mut text = format!("{heading}:\n");
        for check in commands {
            text.push_str(&self.last_run_line(workspace_id, check));
        }
        text
    }

    /// The release brief by SHA for `plans` (config order). One open per
    /// workspace: an older one is withdrawn, the same one answered again.
    fn raise_sha_release_brief(
        &mut self,
        workspace_id: &str,
        plans: &[ShaPlan],
        caller: &ProdCaller,
    ) -> Result<(Vec<String>, Vec<u64>), DaemonError> {
        let mut seqs = self.ensure_coordinator(workspace_id)?;
        let command = Command::ReleasePushSha {
            workspace_id: workspace_id.to_string(),
            steps: plans
                .iter()
                .map(|plan| ReleaseShaStep {
                    repo: plan.repo.repo.clone(),
                    release_branch: plan.repo.release_branch.clone(),
                    from: plan.from.clone(),
                    sha: plan.sha.clone(),
                })
                .collect(),
        };
        let mine = |brief: &Brief| matches!(push_command(brief), Some(Command::ReleasePushSha { workspace_id: w, .. }) if w == workspace_id);
        for brief in self.open_daemon_briefs(BRIEF_KIND_RELEASE)? {
            if !mine(&brief) {
                continue;
            }
            if same_push(push_command(&brief), &command) {
                return Ok((vec![brief.id], seqs));
            }
            seqs.extend(self.withdraw_daemon_brief(&brief, "replaced by a newer release")?);
        }
        if *caller != ProdCaller::User {
            let declined = self.journal.briefs()?.into_iter().any(|brief| {
                brief.kind.as_deref() == Some(BRIEF_KIND_RELEASE)
                    && matches!(brief.status, BriefStatus::Answered | BriefStatus::Dismissed)
                    && same_push(push_command(&brief), &command)
                    && brief
                        .answer
                        .as_ref()
                        .is_none_or(|answer| answer.action.as_deref() != Some("push"))
            });
            if declined {
                return Err(refuse(
                    "the user said Not yet to these SHAs; propose again once something changed or they ask",
                ));
            }
        }
        let config = self.production_config(workspace_id);
        let ranges: Vec<String> = plans
            .iter()
            .map(|plan| {
                format!(
                    "{} {}..{}",
                    if plan.repo.repo.is_empty() {
                        plan.repo.release_branch.clone()
                    } else {
                        format!("{} {}", plan.repo.repo, plan.repo.release_branch)
                    },
                    if plan.from.is_empty() {
                        "new"
                    } else {
                        short(&plan.from)
                    },
                    short(&plan.sha)
                )
            })
            .collect();
        let title = format!("Release: push {}", ranges.join(", "));
        let mut text = format!(
            "Proposed by {}. On Push, per repo in this order: fetch, check the fast-forward again, pre-push commands, `git push origin <sha>:refs/heads/<branch>` (never forced), deploy commands, post-push commands. It stops at the first failure and reports what was and was not done; nothing is rolled back.\n\n",
            caller.label()
        );
        text.push_str(&self.commands_text(
            workspace_id,
            &config,
            ProdWhen::PrePush,
            None,
            "**Before the first repo** (pre-push)",
        ));
        for (index, plan) in plans.iter().enumerate() {
            let repo = &plan.repo.repo;
            let branch = &plan.repo.release_branch;
            text.push_str(&format!(
                "\n### {}. {} → origin/{branch}\n`origin/{branch}` {}..{} ({} commit{}). Fast-forward: yes{}.\n",
                index + 1,
                repo_label(repo),
                if plan.from.is_empty() { "new" } else { short(&plan.from) },
                short(&plan.sha),
                plan.ahead,
                if plan.ahead == 1 { "" } else { "s" },
                if plan.from.is_empty() {
                    " (origin has no such branch: the push creates it)"
                } else {
                    ""
                }
            ));
            for commit in &plan.commits {
                text.push_str(&format!("- {} {}\n", short(&commit.sha), commit.subject));
            }
            if plan.ahead as usize > plan.commits.len() {
                text.push_str(&format!(
                    "- … {} more\n",
                    plan.ahead as usize - plan.commits.len()
                ));
            }
            text.push_str(&self.commands_text(
                workspace_id,
                &config,
                ProdWhen::PrePush,
                Some(repo),
                "Pre-push",
            ));
            text.push_str(&self.commands_text(
                workspace_id,
                &config,
                ProdWhen::Deploy,
                Some(repo),
                "Deploy",
            ));
            if plan.triggers.is_empty() {
                text.push_str("The push triggers: no workflows\n");
            } else {
                text.push_str("The push triggers:\n");
                for trigger in &plan.triggers {
                    let class = serde_json::to_value(trigger.class)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_default();
                    text.push_str(&format!("- {} ({}, {class})\n", trigger.name, trigger.file));
                }
            }
            text.push_str(&self.commands_text(
                workspace_id,
                &config,
                ProdWhen::PostPush,
                Some(repo),
                "Post-push",
            ));
        }
        text.push('\n');
        text.push_str(&self.commands_text(
            workspace_id,
            &config,
            ProdWhen::Deploy,
            None,
            "**After the last repo** (deploy)",
        ));
        text.push_str(&self.commands_text(
            workspace_id,
            &config,
            ProdWhen::PostPush,
            None,
            "**After the last repo** (post-push)",
        ));
        seqs.extend(self.raise_daemon_brief(crate::briefs::NewBrief {
            run_id: role_run_id(workspace_id, COORDINATOR_ROLE),
            from: BRIEF_FROM_DAEMON.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Soon,
            title,
            blocks: vec![BriefBlock::Markdown { text }],
            answer_spec: Some(BriefAnswerKind::Action),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            kind: Some(BRIEF_KIND_RELEASE.into()),
            permission: None,
            actions: vec![
                BriefAction {
                    id: "push".into(),
                    label: "Push".into(),
                    command: Some(command.clone()),
                    recommended: false,
                },
                BriefAction {
                    id: "not-yet".into(),
                    label: "Not yet".into(),
                    command: None,
                    recommended: false,
                },
            ],
        })?);
        let id = self
            .open_daemon_briefs(BRIEF_KIND_RELEASE)?
            .into_iter()
            .rfind(|brief| same_push(push_command(brief), &command))
            .map(|brief| brief.id)
            .ok_or_else(|| refuse("the release brief was not raised"))?;
        tracing::info!(brief = %id, workspace = workspace_id, by = %caller.by(), "release brief by SHA raised");
        Ok((vec![id], seqs))
    }

    /// What `ReleasePushSha` runs, in order, once its open release brief
    /// is found (a push follows only the user's answer to it) and the
    /// config still names the same branches.
    fn release_sha_parts(
        &mut self,
        workspace_id: &str,
        steps: &[ReleaseShaStep],
    ) -> Result<(Brief, Vec<Part>), DaemonError> {
        let command = Command::ReleasePushSha {
            workspace_id: workspace_id.to_string(),
            steps: steps.to_vec(),
        };
        let brief = self
            .open_daemon_briefs(BRIEF_KIND_RELEASE)?
            .into_iter()
            .find(|brief| same_push(push_command(brief), &command))
            .ok_or_else(|| {
                refuse("no open release brief for these SHAs: a push follows only the user's Push answer to one")
            })?;
        let config = self.production_config(workspace_id);
        for step in steps {
            if config
                .repo(&step.repo)
                .is_none_or(|repo| repo.release_branch != step.release_branch)
            {
                let why = format!(
                    "the production config of {} changed since the brief (release branch {})",
                    repo_label(&step.repo),
                    step.release_branch
                );
                self.withdraw_daemon_brief(&brief, &format!("not pushed: {why}"))?;
                return Err(refuse(format!(
                    "not pushed: {why}. The release brief was withdrawn; propose the release again"
                )));
            }
        }
        let by = "user".to_string();
        let brief_id = Some(brief.id.clone());
        let mut parts = Vec::new();
        for check in config.commands(ProdWhen::PrePush, None) {
            parts.push(Part::Command(self.prod_job(
                workspace_id,
                check,
                by.clone(),
                brief_id.clone(),
            )?));
        }
        for step in steps {
            let repo = Some(step.repo.as_str());
            for check in config.commands(ProdWhen::PrePush, repo) {
                parts.push(Part::Command(self.prod_job(
                    workspace_id,
                    check,
                    by.clone(),
                    brief_id.clone(),
                )?));
            }
            parts.push(Part::Push {
                step: step.clone(),
                dir: self.prod_dir(workspace_id, repo)?,
            });
            for when in [ProdWhen::Deploy, ProdWhen::PostPush] {
                for check in config.commands(when, repo) {
                    parts.push(Part::Command(self.prod_job(
                        workspace_id,
                        check,
                        by.clone(),
                        brief_id.clone(),
                    )?));
                }
            }
        }
        for when in [ProdWhen::Deploy, ProdWhen::PostPush] {
            for check in config.commands(when, None) {
                parts.push(Part::Command(self.prod_job(
                    workspace_id,
                    check,
                    by.clone(),
                    brief_id.clone(),
                )?));
            }
        }
        Ok((brief, parts))
    }

    /// One repo of a release by SHA pushed: journaled.
    fn release_sha_pushed(
        &mut self,
        workspace_id: &str,
        brief: &Brief,
        step: &ReleaseShaStep,
        from: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        Ok(vec![self.journal.append(&Event::ReleasePushed {
            workspace_id: workspace_id.to_string(),
            repo: step.repo.clone(),
            base_branch: step.release_branch.clone(),
            from: from.to_string(),
            to: step.sha.clone(),
            plans: Vec::new(),
            by: "user".into(),
            at: self.now().to_string(),
            target_branch: Some(step.release_branch.clone()),
            brief_id: Some(brief.id.clone()),
        })?])
    }

    /// The end of a release by SHA: the Coordinator told; on a failure the
    /// brief withdrawn and the user told what was and was not done.
    fn release_sha_done(
        &mut self,
        workspace_id: &str,
        brief: &Brief,
        report: Report,
        left: &[String],
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = report.seqs;
        let done = if report.done.is_empty() {
            "- nothing\n".to_string()
        } else {
            report
                .done
                .iter()
                .map(|line| format!("- {line}\n"))
                .collect()
        };
        let Some(failure) = report.failure else {
            tracing::info!(brief = %brief.id, workspace = workspace_id, "release by SHA done");
            // It ran to the end: each repo's last release.
            for (step, from, tree) in report.pushed {
                seqs.extend(self.record_release(
                    workspace_id,
                    &step.repo,
                    &step.release_branch,
                    &from,
                    &step.sha,
                    tree,
                    &brief.id,
                )?);
            }
            seqs.extend(self.tell_coordinator(
                workspace_id,
                "release_pushed",
                format!("Released: {}", brief.title),
                format!(
                    "The user approved release brief {} \"{}\" and it ran to the end:\n{done}Tell the user in a line; failures of checks after this come to you as usual.",
                    brief.id, brief.title
                ),
            )?);
            return Ok(seqs);
        };
        tracing::warn!(brief = %brief.id, workspace = workspace_id, failure, "release by SHA stopped");
        let not_done = if left.is_empty() {
            "- nothing\n".to_string()
        } else {
            left.iter().map(|line| format!("- {line}\n")).collect()
        };
        let summary = format!(
            "Stopped: {failure}\n\nDone:\n{done}\nNot done:\n{not_done}\nNothing was forced or rolled back. A rollback, or the rest, is another release brief."
        );
        seqs.extend(self.withdraw_daemon_brief(brief, &format!("stopped: {failure}"))?);
        seqs.extend(self.tell_coordinator(
            workspace_id,
            "release_push_failed",
            format!("Release stopped: {}", brief.title),
            format!(
                "Release brief {} \"{}\" was answered Push and stopped.\n{summary}\nLook at the logs (sambl prod log), fix what stands in the way or ask the user, and propose again.",
                brief.id, brief.title
            ),
        )?);
        seqs.extend(self.raise_daemon_brief(crate::briefs::NewBrief {
            run_id: role_run_id(workspace_id, COORDINATOR_ROLE),
            from: BRIEF_FROM_DAEMON.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Soon,
            title: format!("Release stopped: {}", brief.title),
            blocks: vec![BriefBlock::Markdown {
                text: summary.clone(),
            }],
            answer_spec: Some(BriefAnswerKind::Action),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            kind: Some(BRIEF_KIND_RELEASE_FAILED.into()),
            permission: None,
            actions: vec![BriefAction {
                id: "ok".into(),
                label: "Seen".into(),
                command: None,
                recommended: true,
            }],
        })?);
        Err(refuse(format!(
            "release stopped: {failure}. Done: {}. Not done: {}",
            if report.done.is_empty() {
                "nothing".into()
            } else {
                report.done.join("; ")
            },
            if left.is_empty() {
                "nothing".into()
            } else {
                left.join("; ")
            }
        )))
    }
}

fn checked_repo(repo: &str) -> Result<String, DaemonError> {
    let repo = normalize_repo(repo);
    if repo.split('/').any(|part| part == "..") || Path::new(&repo).is_absolute() {
        return Err(refuse(format!(
            "{repo:?} is not a path relative to the workspace root"
        )));
    }
    Ok(repo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_push_never_forces() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let args = push_args(sha, "master").unwrap();
        assert_eq!(
            args,
            ["push", "origin", &format!("{sha}:refs/heads/master")]
        );
        assert!(args
            .iter()
            .all(|arg| !arg.starts_with('+') && !arg.contains("--force") && arg != "-f"));
        for branch in [
            "+master",
            "--force",
            "-f",
            "a:b",
            "refs/heads/x",
            "a b",
            "",
            "x..y",
            "x+y",
        ] {
            assert!(push_args(sha, branch).is_err(), "{branch:?}");
        }
        assert!(push_args("+0123456", "master").is_err());
        assert!(push_args("HEAD", "master").is_err());
    }

    #[test]
    fn secrets_in_output_are_masked_by_line() {
        let text = "rows: 12\nDATABASE_PASSWORD=hunter2hunter2\nok";
        let masked = mask_secrets(text);
        assert!(!masked.contains("hunter2"), "{masked}");
        assert!(masked.starts_with("rows: 12\n[line hidden: looks like a password]"));
        assert!(masked.ends_with("\nok"));
    }

    #[test]
    fn config_edits_are_the_users_only() {
        assert!(config_refusal(None).is_none());
        assert!(config_refusal(Some("user")).is_none());
        assert!(config_refusal(Some(" ")).is_none());
        assert!(config_refusal(Some("agent-1")).is_some());
    }
}
