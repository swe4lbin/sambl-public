//! Forking a plan (`RunFork`): a new plan that starts from another plan's
//! current state and goes on separately. The source never changes.
//!
//! The fork copies the source's root, bases, settings, notes, waits and
//! parent, and its stages with new IDs: done stays done (its work is in the
//! copied plan branch), running, failed and queued become queued, proposed
//! stays proposed. The auto-added Verify plan stage is left out; the fork
//! gets its own when its settings ask for one. Attempts, panes, briefs,
//! messages, checks, slider suggestions and landing records stay with the
//! source.
//!
//! Each source plan branch gets a fork plan branch (with its plan worktree)
//! at the source tip, with the same base commit (`forked_from`), so diffs,
//! landing and the unchanged check work as for any plan, and either plan
//! lands first. The Git work runs between short looks at the daemon
//! ([`Access`]), like dispatch and landing. Knowledge proposed on the source
//! branch follows its commits into the fork (`knowledge_sync`).

use crate::disk::CheckoutError;
use crate::multirepo::join_rel;
use crate::prepare::{ensure_disk_space, Access};
use crate::{family, plan_branch_in, worktrees, Daemon, DaemonError};
use sambl_wire::*;
use std::path::PathBuf;

/// The default title of a fork of `source`.
pub(crate) fn fork_title(source: &str) -> String {
    format!("{source} (fork)")
}

/// One fork plan branch to create: in `repo` (the user's checkout of
/// `source.repo`), at the source tip, checked out at `path`.
struct BranchJob {
    repo: PathBuf,
    source: PlanRepoBranch,
    branch: String,
    path: PathBuf,
}

/// A plan branch created for the fork, removed again if the fork is not
/// journaled.
struct Created {
    repo: PathBuf,
    branch: String,
    path: PathBuf,
    tip: String,
}

/// `RunFork`: validate, create the fork plan branches outside the lock,
/// then journal the fork (paused) with its stages in one batch.
pub(crate) fn fork_run<A: Access>(
    d: &mut A,
    run_id: &RunId,
    title: Option<String>,
    include_unfinished: bool,
    by: Option<String>,
) -> Result<Vec<u64>, DaemonError> {
    let (source, fork_id, jobs) = d.with(|d| -> Result<_, DaemonError> {
        let source = d.fork_source(run_id)?;
        let fork_id = RunId(d.fresh_id("run"));
        let shell = Run {
            id: fork_id.clone(),
            ..source.clone()
        };
        let root = d
            .worktree_base_of(&shell)
            .join("sambl-plans")
            .join(&d.instance_id)
            .join(&fork_id.0);
        let branch = plan_branch_in(&d.instance_id, &fork_id.0);
        let mut jobs = Vec::new();
        for plan in &source.branches {
            let repo = Daemon::repo_dir(&source, &plan.repo).ok_or_else(|| {
                DaemonError::Rejected(format!(
                    "repo {} of plan {} is missing from {}; nothing was forked",
                    if plan.repo.is_empty() {
                        "."
                    } else {
                        &plan.repo
                    },
                    source.id.0,
                    source.root
                ))
            })?;
            jobs.push(BranchJob {
                repo,
                source: plan.clone(),
                branch: branch.clone(),
                path: join_rel(&root, &plan.repo),
            });
        }
        Ok((source, fork_id, jobs))
    })?;
    let mut created: Vec<Created> = Vec::new();
    let mut branches = Vec::new();
    for job in &jobs {
        match create_branch(d, &source.id, job) {
            Ok(tip) => {
                created.push(Created {
                    repo: job.repo.clone(),
                    branch: job.branch.clone(),
                    path: job.path.clone(),
                    tip,
                });
                branches.push(PlanRepoBranch {
                    repo: job.source.repo.clone(),
                    base_branch: job.source.base_branch.clone(),
                    plan_branch: job.branch.clone(),
                    worktree: job.path.to_string_lossy().into_owned(),
                    forked_from: job.source.forked_from.clone(),
                    landed: None,
                    unchanged: false,
                });
            }
            Err(error) => {
                remove_created(&created);
                return Err(DaemonError::Rejected(format!(
                    "could not fork plan {}: {error}; nothing was forked",
                    source.id.0
                )));
            }
        }
    }
    let commits = created
        .iter()
        .zip(&jobs)
        .map(|(created, job)| PlanForkCommit {
            repo: job.source.repo.clone(),
            commit: created.tip.clone(),
        })
        .collect();
    let result = d.with(|d| {
        d.journal_fork(
            run_id,
            fork_id,
            title,
            include_unfinished,
            by,
            branches,
            commits,
        )
    });
    if result.is_err() {
        remove_created(&created);
    }
    result
}

/// Create the fork plan branch of `job` at the source plan branch tip, with
/// its plan worktree. Returns the tip.
fn create_branch<A: Access>(d: &mut A, source: &RunId, job: &BranchJob) -> Result<String, String> {
    let tip = worktrees::rev_parse(&job.repo, &format!("refs/heads/{}", job.source.plan_branch))
        .map_err(|_| {
            format!(
                "its plan branch {} is missing in {}",
                job.source.plan_branch,
                job.repo.display()
            )
        })?;
    if worktrees::branch_exists(&job.repo, &job.branch) {
        return Err(format!(
            "branch {} already exists; it was left untouched",
            job.branch
        ));
    }
    if job.path.exists() {
        return Err(format!(
            "plan worktree path already exists: {}",
            job.path.display()
        ));
    }
    // The fork's worktrees go to the same volume as the source's.
    ensure_disk_space(d, source, Some((&job.repo, &tip))).map_err(|shortage| {
        CheckoutError::LowDisk(shortage)
            .to_string()
            .replace("waiting for disk space", "not enough disk space")
    })?;
    if let Some(parent) = job.path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    worktrees::create_from(&job.repo, &job.path, &job.branch, &tip)?;
    tracing::info!(source = %source.0, branch = %job.branch, %tip, "fork plan branch created");
    Ok(tip)
}

/// Undo [`create_branch`] for a fork that was not journaled.
fn remove_created(created: &[Created]) {
    for branch in created.iter().rev() {
        if let Err(error) = worktrees::remove_plan_worktree(&branch.repo, &branch.path) {
            tracing::warn!(path = %branch.path.display(), %error, "could not remove an unused fork plan worktree");
        }
        if let Err(error) = worktrees::delete_branch(&branch.repo, &branch.branch, &branch.tip) {
            tracing::warn!(branch = %branch.branch, %error, "could not delete an unused fork plan branch");
        }
    }
}

/// The fork's copy of `stage`, with the new `id`.
fn forked_stage(stage: &Stage, id: StageId) -> Stage {
    let done = stage.status == StageStatus::Done;
    let skipped = stage.status == StageStatus::Skipped;
    Stage {
        id,
        status: if done || skipped {
            stage.status
        } else {
            StageStatus::Queued
        },
        progress: if done { stage.progress } else { 0.0 },
        done_items: if done { stage.done_items } else { 0 },
        total_items: stage.total_items,
        owner: None,
        risk_accepted: None,
        ..stage.clone()
    }
}

impl Daemon {
    /// The plan `run_id` if it can be forked: a plan that exists and is not
    /// archived (nor its parent).
    fn fork_source(&self, run_id: &RunId) -> Result<Run, DaemonError> {
        let runs = self.journal.runs()?;
        let run = family::find_run(&runs, run_id).ok_or_else(|| {
            DaemonError::Rejected(format!(
                "unknown run {}; `sambl plan list` shows the plans",
                run_id.0
            ))
        })?;
        if run.is_session() {
            return Err(DaemonError::Rejected(format!(
                "{} is a session; only plans can be forked (`sambl session promote` turns a session into a plan)",
                run_id.0
            )));
        }
        if run.archived {
            return Err(DaemonError::Rejected(format!(
                "plan {} is archived; restore it first (`sambl plan restore --run {}`)",
                run_id.0, run_id.0
            )));
        }
        if family::effectively_archived(&runs, run) {
            return Err(DaemonError::Rejected(format!(
                "plan {} is archived with its parent; restore the parent first",
                run_id.0
            )));
        }
        Ok(run.clone())
    }

    /// Journal the fork of `source_id` in one batch: the run (paused, with
    /// its plan branches and lineage) and its stages. The source is read
    /// again here, so a change while the branches were created is copied.
    #[allow(clippy::too_many_arguments)]
    fn journal_fork(
        &mut self,
        source_id: &RunId,
        fork_id: RunId,
        title: Option<String>,
        include_unfinished: bool,
        by: Option<String>,
        branches: Vec<PlanRepoBranch>,
        commits: Vec<PlanForkCommit>,
    ) -> Result<Vec<u64>, DaemonError> {
        let source = self.fork_source(source_id)?;
        let stages = self.journal.stages_of_run(source_id)?;
        let ordered: Vec<&Stage> = source
            .pipeline
            .stages
            .iter()
            .filter_map(|id| stages.iter().find(|stage| stage.id == *id))
            .filter(|stage| !Self::is_auto_verify(stage))
            .collect();
        let done_stages = ordered
            .iter()
            .filter(|stage| stage.status == StageStatus::Done)
            .map(|stage| stage.title.clone())
            .collect();
        let copied: Vec<Stage> = ordered
            .into_iter()
            .filter(|stage| include_unfinished || stage.status == StageStatus::Done)
            .map(|stage| {
                let id = StageId(self.fresh_id("stage"));
                forked_stage(stage, id)
            })
            .collect();
        let title = title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map_or_else(|| fork_title(&source.title), str::to_string);
        let by = by
            .map(|by| by.trim().to_string())
            .filter(|by| !by.is_empty())
            .unwrap_or_else(|| "user".into());
        let at = Self::now_millis().to_string();
        let run = Run {
            ownership: Default::default(),
            id: fork_id.clone(),
            title,
            status: RunStatus::Running,
            pipeline: Pipeline::default(),
            kind: RunKind::Plan,
            session: None,
            root: source.root.clone(),
            archived: false,
            settings: source.settings,
            // The user decides what the fork does first.
            paused: true,
            paused_at: Some(at.clone()),
            paused_by: Some(by),
            base_branches: source.base_branches.clone(),
            branches,
            workspace_repos: source.workspace_repos.clone(),
            parent: source.parent.clone(),
            waits: source.waits.clone(),
            notes: source.notes.clone(),
            slider_suggestions: Vec::new(),
            forked_from: Some(PlanForkOrigin {
                run_id: source.id.clone(),
                title: source.title.clone(),
                at,
                commits,
                done_stages,
            }),
            last_user_contact: None,
            contact_recorded: true,
            kept: false,
        };
        family::validate_plan_family(&self.journal.lean_snapshot()?, &run, None)
            .map_err(DaemonError::Rejected)?;
        let mut events = vec![Event::RunCreated { run }];
        events.extend(copied.into_iter().map(|stage| Event::StageAdded {
            run_id: fork_id.clone(),
            stage,
            after: None,
        }));
        let mut seqs = self.journal.append_all(&events)?;
        tracing::info!(source = %source.id.0, fork = %fork_id.0, "plan forked");
        // Its own Verify plan stage, when its settings ask for one; nothing
        // starts while it is paused.
        seqs.extend(self.dispatch_runnable_stages(&fork_id)?);
        Ok(seqs)
    }

    /// The orchestrator context line of a forked plan; empty otherwise.
    pub(crate) fn fork_context(run: &Run) -> String {
        let Some(origin) = &run.forked_from else {
            return String::new();
        };
        let done = if origin.done_stages.is_empty() {
            "no stage of it was done then".to_string()
        } else {
            format!(
                "the stages done then were: {}",
                origin
                    .done_stages
                    .iter()
                    .map(|title| format!("\"{title}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let branch = if origin.commits.is_empty() {
            "The source had no plan branch yet, so this plan has none until its first stage starts."
        } else {
            "This plan's branch started at the source plan branch tip then, so that work is here; later commits of the source are not, and the two plans land separately (either may land first)."
        };
        format!(
            "Forked from: this plan was forked from \"{}\" ({}); {done}. {branch} Its stages that were running, failed or queued are queued again here; it started paused, so ask the user what it should do first before resuming or adding stages.\n",
            origin.title, origin.run_id.0,
        )
    }
}
