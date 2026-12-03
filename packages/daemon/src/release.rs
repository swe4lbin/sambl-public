//! The release train (ADR-008, "Release duty").
//!
//! **State.** Per workspace repo and base branch: the commits of the local
//! base that `origin/<base>` lacks, as last fetched (no network; a fetch
//! only when the user or a role asks, `ReleaseStatus { fetch }`), the plans whose
//! landing is among them, what a push of the base runs (`deploy`: workflows
//! by trigger class, other CI configs, Prisma migrations) and the latest
//! after-landing check of each of those plans. Git runs off the daemon
//! lock: serving, the maintenance thread takes [`ReleaseJob`]s under it
//! (tips read from ref files), runs them without it and stores the result
//! ([`Daemon::apply_release_states`]). The Git part is cached per base and
//! remote tip; the journal part is read again when a landing, a finished
//! check or a push was journaled. The snapshot carries the cache.
//!
//! **Briefs.** `ReleasePropose` (the Coordinator, or the user from the UI)
//! raises one brief per repo with work to push: "Release <repo>: push
//! <base> <old>..<new>", listing plans, commits, triggered workflows and
//! deploys, migrations and checks, with Push and Not yet. Only the user's
//! Push answer runs `ReleasePush`, which is never accepted on its own.
//!
//! **Push.** [`push`] re-reads both tips with Git first: when either moved
//! since the brief it refuses and withdraws the brief with the reason.
//! Then `git push origin refs/heads/<base>:refs/heads/<base>` (never
//! forced, nothing but the base) off the lock, and `ReleasePushed` is
//! journaled. Every outcome goes to the Coordinator; a failure also to the
//! user.

use crate::multirepo::join_rel;
use crate::prepare::Access;
use crate::role_panes::role_run_id;
use crate::{deploy, worktrees, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Why `ReleasePush` is refused when sent on its own.
pub(crate) const DIRECT_PUSH_REFUSED: &str = "a release is pushed only by the user's Push answer to its release brief (sambl release propose raises one)";

/// How often the maintenance thread looks at the release tips.
const REFRESH_EVERY_MS: u64 = 10_000;
/// Longest a `git push` or `git fetch` may take before it is stopped.
pub(crate) const NETWORK_TIMEOUT: Duration = Duration::from_secs(180);
/// Most commits read to match landed plans against.
const RANGE_MAX: usize = 2_000;
/// Journal kinds after which a repo's journal part is read again.
const STATE_KINDS: [&str; 3] = ["run-landed", "check-finished", "release-pushed"];
/// Journal kinds that may add a workspace repo.
const REPO_KINDS: [&str; 3] = ["run-landed", "plan-branch-created", "run-created"];

/// A workspace repo and its base branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) workspace_id: String,
    pub(crate) repo: String,
    pub(crate) base: String,
    pub(crate) dir: PathBuf,
}

impl Target {
    fn key(&self) -> (String, String, String) {
        (
            self.workspace_id.clone(),
            self.repo.clone(),
            self.base.clone(),
        )
    }
}

/// Local and remote tip of a base, as read from ref files.
type Tips = (Option<String>, Option<String>);

/// What Git says about one base (cached per [`Tips`]).
#[derive(Debug, Clone, Default)]
pub(crate) struct GitPart {
    local: Option<String>,
    origin: Option<String>,
    has_origin: bool,
    ahead: u32,
    behind: u32,
    commits: Vec<PreviewCommit>,
    /// Every commit of the range (up to [`RANGE_MAX`]), to match landings.
    range: HashSet<String>,
    push_triggers: Vec<PushTrigger>,
    other_ci: Vec<String>,
    pending_migrations: Vec<PendingMigration>,
    warnings: Vec<String>,
    error: Option<String>,
}

/// The journal side of one repo's state, read under the lock.
#[derive(Debug, Clone, Default)]
pub(crate) struct JournalPart {
    /// (run, title, landed tip, landed at), oldest first.
    landings: Vec<(RunId, String, String, String)>,
    /// After-landing checks of the landed runs.
    checks: Vec<Check>,
    last_push: Option<ReleasePushRecord>,
}

struct Cached {
    tips: Tips,
    seq: u64,
    git: GitPart,
    state: RepoRelease,
}

/// The release states the daemon knows, and when it last looked.
#[derive(Default)]
pub(crate) struct ReleaseCache {
    last_round: Option<u64>,
    targets_seq: Option<u64>,
    targets: Vec<Target>,
    states: HashMap<(String, String, String), Cached>,
}

/// One repo's state to compute: the journal reads made under the lock,
/// Git without it ([`ReleaseJob::run`]).
pub(crate) struct ReleaseJob {
    target: Target,
    tips: Tips,
    seq: u64,
    journal: JournalPart,
    /// The cached Git part, when the tips did not move.
    git: Option<GitPart>,
    fetch: bool,
    now: u64,
}

/// A [`ReleaseJob`] run.
pub(crate) struct ReleaseDone {
    target: Target,
    tips: Tips,
    seq: u64,
    git: GitPart,
    state: RepoRelease,
}

impl ReleaseJob {
    /// The Git work: a fetch when asked, then the base against its remote.
    pub(crate) fn run(self) -> ReleaseDone {
        let mut fetch_warning = None;
        if self.fetch {
            if let Err(error) = git_timed(
                &self.target.dir,
                &["fetch", "origin", &self.target.base],
                NETWORK_TIMEOUT,
            ) {
                fetch_warning = Some(format!(
                    "fetching origin {} failed: {error}",
                    self.target.base
                ));
            }
        }
        let mut git = match self.git {
            Some(git) if !self.fetch => git,
            _ => GitPart::read(&self.target.dir, &self.target.base),
        };
        git.warnings.extend(fetch_warning);
        let state = compose(&self.target, &git, &self.journal, self.now);
        let tips = if self.fetch {
            read_tips(&self.target)
        } else {
            self.tips
        };
        ReleaseDone {
            target: self.target,
            tips,
            seq: self.seq,
            git,
            state,
        }
    }
}

// -- Git ----------------------------------------------------------------------

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = worktrees::quiet_command("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|error| format!("spawn git: {error}"))?;
    crate::background::progress();
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `git <args>` that may use the network: no prompts, stopped after
/// `timeout`.
pub(crate) fn git_timed(dir: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut child = worktrees::quiet_command("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("spawn git: {error}"))?;
    let reader = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let stdout = reader(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = reader(child.stderr.take().map(|p| Box::new(p) as _));
    // Awake time: a PC asleep meanwhile does not stop Git on waking.
    let deadline = crate::awake::AwakeClock::system().deadline(timeout);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if deadline.passed() => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("stopped after {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => break Err(error.to_string()),
        }
    };
    let (out, err) = (
        stdout.join().unwrap_or_default(),
        stderr.join().unwrap_or_default(),
    );
    match status? {
        status if status.success() => Ok(out),
        _ => Err(err.trim().to_string()),
    }
}

pub(crate) fn rev(dir: &Path, reference: &str) -> Option<String> {
    git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{reference}^{{commit}}"),
        ],
    )
    .ok()
    .map(|sha| sha.trim().to_string())
    .filter(|sha| !sha.is_empty())
}

fn count(dir: &Path, range: &str) -> u32 {
    git(dir, &["rev-list", "--count", range])
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// The base's local and remote-tracking tip from ref files (no Git
/// process): cheap enough under the lock.
fn read_tips(target: &Target) -> Tips {
    (
        worktrees::ref_tip_from_files(&target.dir, &format!("refs/heads/{}", target.base)),
        worktrees::ref_tip_from_files(&target.dir, &format!("refs/remotes/origin/{}", target.base)),
    )
}

pub(crate) fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

impl GitPart {
    fn read(dir: &Path, base: &str) -> GitPart {
        let mut part = GitPart::default();
        if !dir.is_dir() {
            part.error = Some(format!("{} is gone", dir.display()));
            return part;
        }
        let Some(local) = rev(dir, &format!("refs/heads/{base}")) else {
            part.error = Some(format!("no local branch {base}"));
            return part;
        };
        part.has_origin = git(dir, &["remote", "get-url", "origin"]).is_ok();
        part.origin = rev(dir, &format!("refs/remotes/origin/{base}"));
        let range = match &part.origin {
            Some(origin) => format!("{origin}..{local}"),
            None => local.clone(),
        };
        if !part.has_origin {
            part.warnings
                .push("the repo has no remote named origin: nothing to push to".into());
        } else if part.origin.is_none() {
            part.warnings.push(format!(
                "origin has no {base} as last fetched: a push creates it (fetch to check)"
            ));
        }
        part.ahead = count(dir, &range);
        if let Some(origin) = &part.origin {
            part.behind = count(dir, &format!("{local}..{origin}"));
            if part.behind > 0 {
                part.warnings.push(format!(
                    "origin/{base} has {} commit{} the local {base} lacks: a push would be refused (never forced); bring them into {base} first",
                    part.behind,
                    if part.behind == 1 { "" } else { "s" }
                ));
            }
        }
        if part.ahead > 0 {
            let max = format!("--max-count={RELEASE_COMMITS_MAX}");
            part.commits = git(dir, &["log", &max, "--format=%H%x09%s", &range])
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
            let max = format!("--max-count={RANGE_MAX}");
            part.range = git(dir, &["rev-list", &max, &range])
                .unwrap_or_default()
                .lines()
                .map(|sha| sha.trim().to_string())
                .collect();
            let triggered = deploy::push_triggers(dir, &local, base);
            part.other_ci = deploy::other_ci_configs(dir, &local);
            if let Some(origin) = &part.origin {
                let (pending, warning) =
                    deploy::pending_prisma(dir, origin, &local, base, &triggered);
                part.pending_migrations = pending;
                part.warnings.extend(warning);
            }
            part.push_triggers = triggered.into_iter().map(|t| t.trigger).collect();
            for trigger in part.push_triggers.iter().filter(|t| deploy::may_deploy(t)) {
                part.warnings.push(format!(
                    "pushing {base} runs {} ({}); evidence {}",
                    trigger.file,
                    Daemon::trigger_class(trigger.class),
                    trigger.evidence
                ));
            }
        }
        part.local = Some(local);
        part
    }
}

/// One repo's state from its Git and journal parts.
fn compose(target: &Target, git: &GitPart, journal: &JournalPart, now: u64) -> RepoRelease {
    let mut plans: Vec<ReleasePlan> = Vec::new();
    for (run_id, title, to, at) in journal.landings.iter().rev() {
        if git.range.contains(to) && !plans.iter().any(|plan| plan.run_id == *run_id) {
            plans.push(ReleasePlan {
                run_id: run_id.clone(),
                title: title.clone(),
                landed_to: to.clone(),
                landed_at: at.clone(),
            });
        }
    }
    let mut checks = Vec::new();
    let mut warnings = git.warnings.clone();
    for plan in &plans {
        let checked = |check: &&Check| {
            check.run_id == plan.run_id
                && check.purpose == CheckPurpose::AfterLanding
                && (check.commit.as_deref() == Some(plan.landed_to.as_str())
                    || check.repo_commits.iter().any(|commit| {
                        commit.repo == target.repo && commit.commit == plan.landed_to
                    }))
        };
        let Some(check) = journal.checks.iter().rfind(checked) else {
            continue;
        };
        match check.status {
            CheckState::Fail | CheckState::Timeout => warnings.push(format!(
                "the after-landing check {} of \"{}\" failed{}",
                check.id,
                plan.title,
                check
                    .failing_command
                    .as_deref()
                    .map(|command| format!(" (`{command}`)"))
                    .unwrap_or_default()
            )),
            CheckState::Running => warnings.push(format!(
                "the after-landing check {} of \"{}\" is still running",
                check.id, plan.title
            )),
            _ => {}
        }
        checks.push(ReleaseCheck {
            check_id: check.id.clone(),
            run_id: check.run_id.clone(),
            commit: Some(plan.landed_to.clone()),
            status: check.status,
            finished_at: check.finished_at.clone(),
            failing_command: check.failing_command.clone(),
        });
    }
    RepoRelease {
        workspace_id: target.workspace_id.clone(),
        repo: target.repo.clone(),
        base_branch: target.base.clone(),
        local_sha: git.local.clone(),
        origin_sha: git.origin.clone(),
        has_origin: git.has_origin,
        ahead: git.ahead,
        behind: git.behind,
        commits: git.commits.clone(),
        plans,
        push_triggers: git.push_triggers.clone(),
        other_ci: git.other_ci.clone(),
        pending_migrations: git.pending_migrations.clone(),
        checks,
        warnings,
        last_push: journal.last_push.clone(),
        error: git.error.clone(),
        computed_at: now.to_string(),
    }
}

/// `repo` for people: "the repo" for a single-repo workspace.
fn repo_name(repo: &str) -> &str {
    if repo.is_empty() {
        "the repo"
    } else {
        repo
    }
}

/// The release brief's text.
fn brief_text(state: &RepoRelease, proposed_by: &str) -> String {
    let base = &state.base_branch;
    let to = state.local_sha.as_deref().unwrap_or_default();
    let from = state.origin_sha.as_deref().unwrap_or_default();
    let mut text = format!(
        "Push **{base}** of {} to origin: {}..{} ({} commit{}). Proposed by {proposed_by}.\n",
        repo_name(&state.repo),
        if from.is_empty() {
            "(new branch)"
        } else {
            short(from)
        },
        short(to),
        state.ahead,
        if state.ahead == 1 { "" } else { "s" }
    );
    text.push_str("\n**Landed plans**\n");
    if state.plans.is_empty() {
        text.push_str("- none: these commits did not come from a Sambl landing\n");
    }
    for plan in &state.plans {
        text.push_str(&format!(
            "- \"{}\" ({}) at {}\n",
            plan.title,
            plan.run_id.0,
            short(&plan.landed_to)
        ));
    }
    text.push_str(&format!("\n**Commits** ({})\n", state.ahead));
    for commit in &state.commits {
        text.push_str(&format!("- {} {}\n", short(&commit.sha), commit.subject));
    }
    if (state.ahead as usize) > state.commits.len() {
        text.push_str(&format!(
            "- and {} more\n",
            state.ahead as usize - state.commits.len()
        ));
    }
    text.push_str("\n**A push runs**\n");
    if state.push_triggers.is_empty() {
        text.push_str("- no GitHub workflow\n");
    }
    for trigger in &state.push_triggers {
        text.push_str(&format!(
            "- {}: {} (`{}`)\n",
            Daemon::trigger_class(trigger.class),
            trigger.name,
            trigger.file
        ));
    }
    for other in &state.other_ci {
        text.push_str(&format!("- {other}\n"));
    }
    if !state.pending_migrations.is_empty() {
        text.push_str("\n**Migrations**\n");
        for migration in &state.pending_migrations {
            text.push_str(&format!(
                "- {} `{}`: {}\n",
                migration.tool,
                migration.path,
                migration.applied_by.as_deref().map_or_else(
                    || "nothing applies it".to_string(),
                    |by| format!("applied by {by}")
                )
            ));
        }
    }
    if !state.checks.is_empty() {
        text.push_str("\n**After-landing checks**\n");
        for check in &state.checks {
            text.push_str(&format!(
                "- {} of {}: {:?}\n",
                check.check_id, check.run_id.0, check.status
            ));
        }
    }
    if !state.warnings.is_empty() {
        text.push_str("\n**Before you push**\n");
        for warning in &state.warnings {
            text.push_str(&format!("- {warning}\n"));
        }
    }
    text.push_str(&format!(
        "\nOnly Push pushes, and only {base}: the daemon first checks that {base} is still at {} and origin/{base} at {}, and never forces.",
        short(to),
        if from.is_empty() { "nothing" } else { short(from) }
    ));
    text
}

/// The `ReleasePush` a release brief's Push action carries.
pub(crate) fn push_command(brief: &Brief) -> Option<&Command> {
    brief
        .actions
        .iter()
        .find(|action| action.id == "push")?
        .command
        .as_ref()
}

/// A release brief, and a cloud push approval brief
/// (`cloud::is_push_approval`), is answered by the user only (in the
/// window, on a paired device or from their own shell), never by an agent.
pub(crate) fn check_release_answerer(
    brief: &Brief,
    by: Option<BriefResponder>,
    by_id: Option<&str>,
) -> Result<(), DaemonError> {
    let release = brief.kind.as_deref() == Some(BRIEF_KIND_RELEASE);
    if !release && !crate::cloud::is_push_approval(brief) {
        return Ok(());
    }
    let agent = by_id.is_some_and(|id| id.trim().starts_with("agent-"))
        || matches!(
            by,
            Some(BriefResponder::Agent | BriefResponder::Orchestrator)
        );
    if agent {
        return Err(DaemonError::Rejected(format!(
            "brief {} is {}: only the user answers it",
            brief.id,
            if release {
                "a release"
            } else {
                "a push approval"
            }
        )));
    }
    Ok(())
}

/// Whether `brief_push` is the push `command` asks for.
pub(crate) fn same_push(brief_push: Option<&Command>, command: &Command) -> bool {
    brief_push
        .is_some_and(|push| serde_json::to_value(push).ok() == serde_json::to_value(command).ok())
}

// -- Stepwise commands --------------------------------------------------------

/// `ReleaseStatus`: the release state of a workspace's repos, computed now
/// (Git between looks at the daemon) and cached.
pub(crate) fn status<A: Access>(
    d: &mut A,
    workspace_id: &str,
    repo: Option<&str>,
    fetch: bool,
    by: Option<&str>,
) -> Result<Vec<RepoRelease>, DaemonError> {
    let jobs = d.with(|d| d.release_jobs_for(workspace_id, repo, fetch, by))?;
    let done: Vec<ReleaseDone> = jobs.into_iter().map(ReleaseJob::run).collect();
    Ok(d.with(|d| d.apply_release_states(done)))
}

/// `ReleasePropose`: release briefs for the repos with work to push.
pub(crate) fn propose<A: Access>(
    d: &mut A,
    workspace_id: &str,
    repo: Option<&str>,
    by: Option<&str>,
) -> Result<(Vec<String>, Vec<u64>), DaemonError> {
    let proposer = d.with(|d| d.release_proposer(workspace_id, by))?;
    let states = status(d, workspace_id, repo, false, None)?;
    d.with(|d| d.raise_release_briefs(workspace_id, &states, &proposer))
}

/// `ReleasePush`, as the user's Push answer to its open release brief.
pub(crate) fn push<A: Access>(
    d: &mut A,
    workspace_id: &str,
    repo: &str,
    base: &str,
    from: &str,
    to: &str,
) -> Result<Vec<u64>, DaemonError> {
    let (brief, target, journal) =
        d.with(|d| d.release_push_inputs(workspace_id, repo, base, from, to))?;
    // The tips the brief showed, read again with Git.
    let local = rev(&target.dir, &format!("refs/heads/{base}")).unwrap_or_default();
    let origin = rev(&target.dir, &format!("refs/remotes/origin/{base}")).unwrap_or_default();
    if local != to || origin != from {
        let why = format!(
            "the tips moved since the brief: {base} is at {} (the brief showed {}), origin/{base} at {} (the brief showed {})",
            if local.is_empty() { "nothing" } else { short(&local) },
            short(to),
            if origin.is_empty() { "nothing" } else { short(&origin) },
            if from.is_empty() { "nothing" } else { short(from) },
        );
        d.with(|d| d.release_push_failed(&brief, &target, &why, false))?;
        return Err(DaemonError::Rejected(format!(
            "not pushed: {why}. The release brief was withdrawn; propose the release again"
        )));
    }
    let range: HashSet<String> = git(
        &target.dir,
        &[
            "rev-list",
            &format!("--max-count={RANGE_MAX}"),
            &if from.is_empty() {
                to.to_string()
            } else {
                format!("{from}..{to}")
            },
        ],
    )
    .unwrap_or_default()
    .lines()
    .map(|sha| sha.trim().to_string())
    .collect();
    let mut plans: Vec<RunId> = Vec::new();
    for (run_id, _, landed, _) in &journal.landings {
        if range.contains(landed) && !plans.contains(run_id) {
            plans.push(run_id.clone());
        }
    }
    tracing::info!(
        workspace = workspace_id,
        repo,
        base,
        from,
        to,
        "pushing a release"
    );
    let refspec = format!("refs/heads/{base}:refs/heads/{base}");
    match git_timed(&target.dir, &["push", "origin", &refspec], NETWORK_TIMEOUT) {
        Ok(_) => d.with(|d| d.release_pushed(&brief, &target, from, to, plans)),
        Err(error) => {
            let why = format!("git push origin {base} failed: {error}");
            d.with(|d| d.release_push_failed(&brief, &target, &why, true))?;
            Err(DaemonError::Rejected(format!(
                "not pushed: {why}. The release brief was withdrawn"
            )))
        }
    }
}

// -- Daemon -------------------------------------------------------------------

impl Daemon {
    /// The workspace repos and bases with plan branches or landings, read
    /// again when one may have been added.
    fn release_targets(&mut self) -> Result<Vec<Target>, DaemonError> {
        let seq = self.journal.latest_seq_of(&REPO_KINDS)?;
        if self.release.targets_seq == Some(seq) {
            return Ok(self.release.targets.clone());
        }
        let archived: HashSet<String> = self
            .journal
            .workspaces()?
            .into_iter()
            .filter(|workspace| workspace.archived)
            .map(|workspace| workspace.id)
            .collect();
        let runs: HashMap<RunId, Run> = self
            .journal
            .runs()?
            .into_iter()
            .map(|run| (run.id.clone(), run))
            .collect();
        let mut targets: Vec<Target> = Vec::new();
        let mut add = |run: &Run, repo: &str, base: &str| {
            if run.root.trim().is_empty() || base.is_empty() {
                return;
            }
            let workspace_id = workspace_key(&run.root, &run.id);
            if archived.contains(&workspace_id)
                || targets.iter().any(|target| {
                    target.workspace_id == workspace_id
                        && target.repo == repo
                        && target.base == base
                })
            {
                return;
            }
            targets.push(Target {
                workspace_id,
                repo: repo.to_string(),
                base: base.to_string(),
                dir: join_rel(Path::new(&run.root), repo),
            });
        };
        for run in runs.values() {
            for branch in &run.branches {
                add(run, &branch.repo, &branch.base_branch);
            }
        }
        for landing in self.journal.run_landings()? {
            if let Some(run) = runs.get(&landing.run_id) {
                add(run, &landing.repo, &landing.base_branch);
            }
        }
        targets.sort_by_key(Target::key);
        self.release.targets_seq = Some(seq);
        self.release.targets = targets.clone();
        Ok(targets)
    }

    /// The journal part of `target`'s state.
    fn release_journal(&self, target: &Target) -> Result<JournalPart, DaemonError> {
        let mut part = JournalPart::default();
        let mut runs: HashMap<RunId, Option<Run>> = HashMap::new();
        for landing in self.journal.run_landings()? {
            if landing.repo != target.repo || landing.base_branch != target.base {
                continue;
            }
            let run = runs
                .entry(landing.run_id.clone())
                .or_insert_with(|| self.journal.run(&landing.run_id).ok().flatten());
            let Some(run) = run.as_ref() else { continue };
            if workspace_key(&run.root, &run.id) != target.workspace_id {
                continue;
            }
            part.landings
                .push((landing.run_id, run.title.clone(), landing.to, landing.at));
        }
        let landed: HashSet<&RunId> = part.landings.iter().map(|landing| &landing.0).collect();
        for run_id in landed {
            part.checks.extend(
                self.journal
                    .checks_of_run(run_id)?
                    .into_iter()
                    .filter(|check| check.purpose == CheckPurpose::AfterLanding),
            );
        }
        part.checks
            .sort_by_key(|check| check.started_at.parse::<u64>().unwrap_or(0));
        part.last_push = self.journal.release_pushes()?.into_iter().rfind(|push| {
            push.workspace_id == target.workspace_id
                && push.repo == target.repo
                && push.base_branch == target.base
        });
        Ok(part)
    }

    fn release_job(
        &self,
        target: Target,
        tips: Tips,
        seq: u64,
        fetch: bool,
    ) -> Result<ReleaseJob, DaemonError> {
        let cached = self.release.states.get(&target.key());
        let git = cached
            .filter(|cached| cached.tips == tips && tips.0.is_some())
            .map(|cached| cached.git.clone());
        Ok(ReleaseJob {
            journal: self.release_journal(&target)?,
            target,
            tips,
            seq,
            git,
            fetch,
            now: self.now(),
        })
    }

    /// The maintenance round's jobs: repos whose tips moved or whose
    /// journal part changed since they were computed (at most every
    /// [`REFRESH_EVERY_MS`]).
    pub(crate) fn take_release_jobs(&mut self) -> Vec<ReleaseJob> {
        let now = self.now();
        if self
            .release
            .last_round
            .is_some_and(|last| now >= last && now - last < REFRESH_EVERY_MS)
        {
            return Vec::new();
        }
        self.release.last_round = Some(now);
        let jobs = (|| -> Result<Vec<ReleaseJob>, DaemonError> {
            let seq = self.journal.latest_seq_of(&STATE_KINDS)?;
            let mut jobs = Vec::new();
            for target in self.release_targets()? {
                let tips = read_tips(&target);
                let fresh = self
                    .release
                    .states
                    .get(&target.key())
                    .is_some_and(|cached| cached.tips == tips && cached.seq == seq);
                if !fresh {
                    jobs.push(self.release_job(target, tips, seq, false)?);
                }
            }
            Ok(jobs)
        })();
        jobs.unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the release targets");
            Vec::new()
        })
    }

    /// Jobs for `ReleaseStatus`: every repo of the workspace (or `repo`),
    /// whatever the cache holds.
    fn release_jobs_for(
        &mut self,
        workspace_id: &str,
        repo: Option<&str>,
        fetch: bool,
        by: Option<&str>,
    ) -> Result<Vec<ReleaseJob>, DaemonError> {
        let by = by
            .map(str::trim)
            .filter(|by| !by.is_empty() && *by != "user");
        // A role fetches too (ADR-008 section 5, amended 2026-11-21).
        if fetch && by.is_some_and(|agent| self.role_of_agent(agent).is_none()) {
            return Err(DaemonError::Rejected(
                "only the user or a role fetches (release status --fetch from their own shell, the window or a role pane); agents read origin as last fetched".into(),
            ));
        }
        let seq = self.journal.latest_seq_of(&STATE_KINDS)?;
        let targets: Vec<Target> = self
            .release_targets()?
            .into_iter()
            .filter(|target| target.workspace_id == workspace_id)
            .collect();
        if targets.is_empty() {
            return Err(DaemonError::Rejected(format!(
                "workspace {workspace_id} has no plan branches or landings yet, so no release state"
            )));
        }
        let picked: Vec<Target> = targets
            .iter()
            .filter(|target| repo.is_none_or(|repo| target.repo == repo.trim_matches('/')))
            .cloned()
            .collect();
        if picked.is_empty() {
            let known: Vec<&str> = targets.iter().map(|t| repo_name(&t.repo)).collect();
            return Err(DaemonError::Rejected(format!(
                "no repo {} in {workspace_id}; known: {}",
                repo.unwrap_or_default(),
                known.join(", ")
            )));
        }
        picked
            .into_iter()
            .map(|target| {
                let tips = read_tips(&target);
                self.release_job(target, tips, seq, fetch)
            })
            .collect()
    }

    /// Store computed states; their states, in order.
    pub(crate) fn apply_release_states(&mut self, done: Vec<ReleaseDone>) -> Vec<RepoRelease> {
        done.into_iter()
            .map(|done| {
                let state = done.state.clone();
                self.release.states.insert(
                    done.target.key(),
                    Cached {
                        tips: done.tips,
                        seq: done.seq,
                        git: done.git,
                        state: done.state,
                    },
                );
                state
            })
            .collect()
    }

    /// Recompute what is due inline (no serving daemon's maintenance
    /// thread: tests, a direct daemon).
    #[cfg(test)]
    pub(crate) fn refresh_releases(&mut self) {
        self.release.last_round = None;
        let done = self
            .take_release_jobs()
            .into_iter()
            .map(ReleaseJob::run)
            .collect();
        self.apply_release_states(done);
    }

    /// The cached states of active workspaces, for the snapshot.
    pub(crate) fn release_states(&self) -> Vec<RepoRelease> {
        let mut states: Vec<RepoRelease> = self
            .release
            .targets
            .iter()
            .filter_map(|target| self.release.states.get(&target.key()))
            .map(|cached| cached.state.clone())
            .collect();
        states.sort_by(|a, b| {
            (&a.workspace_id, &a.repo, &a.base_branch).cmp(&(
                &b.workspace_id,
                &b.repo,
                &b.base_branch,
            ))
        });
        states
    }

    /// Who proposes a release: the user, or a role of the workspace (by
    /// its pane's agent). Anyone else is refused.
    fn release_proposer(
        &mut self,
        workspace_id: &str,
        by: Option<&str>,
    ) -> Result<String, DaemonError> {
        let Some(agent) = by
            .map(str::trim)
            .filter(|by| !by.is_empty() && *by != "user")
        else {
            return Ok("the user".into());
        };
        match self.role_of_agent(agent) {
            Some(role) if role.workspace_id == workspace_id => Ok(role.name),
            Some(role) => Err(DaemonError::Rejected(format!(
                "{} proposes releases of its own workspace only",
                role.id
            ))),
            None => Err(DaemonError::Rejected(
                "the Coordinator or the user proposes releases; tell the Coordinator: sambl message send --to coordinator --body '...'".into(),
            )),
        }
    }

    /// One release brief per repo with work to push, unless the same tips
    /// are asked already; older open release briefs of a repo are
    /// withdrawn. Refused when no repo has anything to push.
    fn raise_release_briefs(
        &mut self,
        workspace_id: &str,
        states: &[RepoRelease],
        proposer: &str,
    ) -> Result<(Vec<String>, Vec<u64>), DaemonError> {
        self.ensure_coordinator(workspace_id)?;
        let mut seqs = Vec::new();
        let mut ids = Vec::new();
        let mut why_not = Vec::new();
        let by_role = proposer != "the user";
        for state in states {
            let name = repo_name(&state.repo);
            if !state.pushable() {
                let why = if let Some(error) = &state.error {
                    error.clone()
                } else if !state.has_origin {
                    "no origin remote".into()
                } else if state.behind > 0 {
                    format!(
                        "origin/{} has {} commits {} lacks",
                        state.base_branch, state.behind, state.base_branch
                    )
                } else {
                    format!("{} has nothing origin lacks", state.base_branch)
                };
                why_not.push(format!("{name}: {why}"));
                continue;
            }
            let command = Command::ReleasePush {
                workspace_id: workspace_id.to_string(),
                repo: state.repo.clone(),
                base_branch: state.base_branch.clone(),
                from: state.origin_sha.clone().unwrap_or_default(),
                to: state.local_sha.clone().unwrap_or_default(),
            };
            let same_repo = |brief: &Brief| {
                matches!(push_command(brief), Some(Command::ReleasePush { workspace_id: w, repo, base_branch, .. })
                    if w == workspace_id && *repo == state.repo && *base_branch == state.base_branch)
            };
            let mut asked = None;
            for brief in self.open_daemon_briefs(BRIEF_KIND_RELEASE)? {
                if !same_repo(&brief) {
                    continue;
                }
                if same_push(push_command(&brief), &command) {
                    asked = Some(brief.id.clone());
                } else {
                    seqs.extend(self.withdraw_daemon_brief(&brief, "replaced by a newer release")?);
                }
            }
            if let Some(id) = asked {
                ids.push(id);
                continue;
            }
            if by_role {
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
                    why_not.push(format!(
                        "{name}: the user said Not yet to these tips; propose again once more has landed or they ask"
                    ));
                    continue;
                }
            }
            let to = state.local_sha.as_deref().unwrap_or_default();
            let from = state.origin_sha.as_deref().unwrap_or_default();
            let title = format!(
                "Release {name}: push {} {}..{}",
                state.base_branch,
                if from.is_empty() { "new" } else { short(from) },
                short(to)
            );
            let raised = self.raise_daemon_brief(crate::briefs::NewBrief {
                run_id: role_run_id(workspace_id, COORDINATOR_ROLE),
                from: BRIEF_FROM_DAEMON.into(),
                attempt_id: None,
                stage_id: None,
                to: Some(BriefTarget::User),
                urgency: BriefUrgency::Soon,
                title,
                blocks: vec![BriefBlock::Markdown {
                    text: brief_text(state, proposer),
                }],
                answer_spec: Some(BriefAnswerKind::Action),
                default_answer: None,
                timeout_secs: None,
                needs_desk: false,
                kind: Some(BRIEF_KIND_RELEASE.into()),
                permission: None,
                actions: vec![
                    BriefAction {
                        id: "push".into(),
                        label: format!("Push {}", state.base_branch),
                        command: Some(command),
                        recommended: false,
                    },
                    BriefAction {
                        id: "not-yet".into(),
                        label: "Not yet".into(),
                        command: None,
                        recommended: false,
                    },
                ],
            })?;
            seqs.extend(raised);
            if let Some(brief) = self.open_daemon_briefs(BRIEF_KIND_RELEASE)?.into_iter().rfind(|brief| {
                push_command(brief).is_some_and(|c| {
                    matches!(c, Command::ReleasePush { workspace_id: w, repo, to: t, .. } if w == workspace_id && *repo == state.repo && t == to)
                })
            }) {
                tracing::info!(brief = %brief.id, workspace = workspace_id, repo = %state.repo, proposer, "release brief raised");
                ids.push(brief.id);
            }
        }
        if ids.is_empty() {
            return Err(DaemonError::Rejected(format!(
                "nothing to release: {}",
                why_not.join("; ")
            )));
        }
        Ok((ids, seqs))
    }

    /// What `ReleasePush` needs: its open release brief (it is refused
    /// without one: a push follows only the user's answer to it), the repo
    /// and the landings of its base.
    fn release_push_inputs(
        &mut self,
        workspace_id: &str,
        repo: &str,
        base: &str,
        from: &str,
        to: &str,
    ) -> Result<(Brief, Target, JournalPart), DaemonError> {
        let command = Command::ReleasePush {
            workspace_id: workspace_id.to_string(),
            repo: repo.to_string(),
            base_branch: base.to_string(),
            from: from.to_string(),
            to: to.to_string(),
        };
        let brief = self
            .open_daemon_briefs(BRIEF_KIND_RELEASE)?
            .into_iter()
            .find(|brief| same_push(push_command(brief), &command))
            .ok_or_else(|| {
                DaemonError::Rejected(format!(
                    "no open release brief for {} {base} {}..{}: a push follows only the user's Push answer to one",
                    repo_name(repo),
                    short(from),
                    short(to)
                ))
            })?;
        let target = self
            .release_targets()?
            .into_iter()
            .find(|target| {
                target.workspace_id == workspace_id && target.repo == repo && target.base == base
            })
            .ok_or_else(|| {
                DaemonError::Rejected(format!("no repo {} in {workspace_id}", repo_name(repo)))
            })?;
        let journal = self.release_journal(&target)?;
        Ok((brief, target, journal))
    }

    /// A pushed release: journaled, and the Coordinator told.
    fn release_pushed(
        &mut self,
        brief: &Brief,
        target: &Target,
        from: &str,
        to: &str,
        plans: Vec<RunId>,
    ) -> Result<Vec<u64>, DaemonError> {
        let base = &target.base;
        let mut seqs = vec![self.journal.append(&Event::ReleasePushed {
            workspace_id: target.workspace_id.clone(),
            repo: target.repo.clone(),
            base_branch: base.clone(),
            from: from.to_string(),
            to: to.to_string(),
            plans: plans.clone(),
            by: "user".into(),
            at: self.now().to_string(),
            target_branch: None,
            brief_id: Some(brief.id.clone()),
        })?];
        tracing::info!(brief = %brief.id, repo = %target.repo, base, to, "release pushed");
        let plans: Vec<&str> = plans.iter().map(|run| run.0.as_str()).collect();
        seqs.extend(self.tell_coordinator(
            &target.workspace_id,
            "release_pushed",
            format!("Pushed {base} of {}", repo_name(&target.repo)),
            format!(
                "The user approved release brief {} and {base} of {} was pushed to origin: {}..{}{}. CI and deploys of that push run now; after-landing checks that fail for this work come to you as check-failed (pushed).",
                brief.id,
                repo_name(&target.repo),
                if from.is_empty() { "(new branch)" } else { short(from) },
                short(to),
                if plans.is_empty() {
                    String::new()
                } else {
                    format!(", with plans {}", plans.join(", "))
                }
            ),
        )?);
        Ok(seqs)
    }

    /// A refused or failed push: the brief withdrawn, the Coordinator told
    /// and, for a failure, the user too.
    fn release_push_failed(
        &mut self,
        brief: &Brief,
        target: &Target,
        why: &str,
        failed: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        tracing::warn!(brief = %brief.id, repo = %target.repo, base = %target.base, why, "release not pushed");
        let mut seqs = self.withdraw_daemon_brief(brief, &format!("not pushed: {why}"))?;
        seqs.extend(self.tell_coordinator(
            &target.workspace_id,
            "release_push_failed",
            format!("Not pushed: {} of {}", target.base, repo_name(&target.repo)),
            format!(
                "Release brief {} \"{}\" was answered Push, but nothing was pushed: {why}. Look at `sambl release status`, fix what stands in the way (or ask the user), and propose the release again.",
                brief.id, brief.title
            ),
        )?);
        if failed {
            seqs.extend(self.raise_daemon_brief(crate::briefs::NewBrief {
                run_id: role_run_id(&target.workspace_id, COORDINATOR_ROLE),
                from: BRIEF_FROM_DAEMON.into(),
                attempt_id: None,
                stage_id: None,
                to: Some(BriefTarget::User),
                urgency: BriefUrgency::Soon,
                title: format!("Push of {} failed: {}", target.base, repo_name(&target.repo)),
                blocks: vec![BriefBlock::Markdown {
                    text: format!(
                        "{why}\n\nNothing was forced. The Coordinator was told and proposes the release again once it can go."
                    ),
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
        }
        Ok(seqs)
    }

    /// Whether `brief_id` is a release brief.
    pub(crate) fn is_release_brief(&self, brief_id: &str) -> bool {
        matches!(self.journal.brief(brief_id), Ok(Some(brief)) if brief.kind.as_deref() == Some(BRIEF_KIND_RELEASE))
    }

    /// The user's Not yet on a release brief, for the Coordinator.
    pub(crate) fn release_declined(&mut self, brief: &Brief) -> Result<Vec<u64>, DaemonError> {
        if let Some(Command::ReleasePushSha { workspace_id, .. }) = push_command(brief) {
            let workspace_id = workspace_id.clone();
            return self.tell_coordinator(
                &workspace_id,
                "release_declined",
                format!("Not yet: {}", brief.title),
                format!(
                    "The user answered Not yet to release brief {} \"{}\". Nothing was pushed. Do not propose these SHAs again; propose once something changed, or when the user asks.",
                    brief.id, brief.title
                ),
            );
        }
        let Some(Command::ReleasePush {
            workspace_id,
            repo,
            base_branch,
            ..
        }) = push_command(brief).cloned()
        else {
            return Ok(Vec::new());
        };
        self.tell_coordinator(
            &workspace_id,
            "release_declined",
            format!("Not yet: {base_branch} of {}", repo_name(&repo)),
            format!(
                "The user answered Not yet to release brief {} \"{}\". Do not propose these tips again; propose once more has landed, or when the user asks.",
                brief.id, brief.title
            ),
        )
    }

    /// A daemon message for the workspace's Coordinator, batched like any.
    pub(crate) fn tell_coordinator(
        &mut self,
        workspace_id: &str,
        message_type: &str,
        subject: String,
        body: String,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = self.ensure_coordinator(workspace_id)?;
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: role_run_id(workspace_id, COORDINATOR_ROLE),
            from: "daemon".into(),
            to: COORDINATOR_ROLE.into(),
            message_type: message_type.into(),
            subject,
            body,
            stage_id: None,
            attempt_id: None,
            created_at: self.now().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        seqs.push(self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?);
        seqs.extend(self.deliver_to_role(&message)?);
        Ok(seqs)
    }

    /// The push that took `check`'s plan to origin, if one did: for a
    /// check-failed of pushed work.
    pub(crate) fn pushed_with(&self, check: &Check) -> Option<ReleasePushRecord> {
        if check.purpose != CheckPurpose::AfterLanding {
            return None;
        }
        self.journal
            .release_pushes()
            .ok()?
            .into_iter()
            .rfind(|push| push.plans.contains(&check.run_id))
    }

    /// Lines for the Coordinator's daily summary: repos with work to push.
    pub(crate) fn release_summary(&self, workspace_id: &str) -> Vec<String> {
        self.release_states()
            .into_iter()
            .filter(|state| state.workspace_id == workspace_id && state.ahead > 0)
            .map(|state| {
                format!(
                    "- {} {}: {} commit{} not on origin, {} landed plan{}{}",
                    repo_name(&state.repo),
                    state.base_branch,
                    state.ahead,
                    if state.ahead == 1 { "" } else { "s" },
                    state.plans.len(),
                    if state.plans.len() == 1 { "" } else { "s" },
                    if state.warnings.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", state.warnings.join("; "))
                    }
                )
            })
            .collect()
    }
}
