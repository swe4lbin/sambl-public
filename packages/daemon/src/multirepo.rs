//! Multi-repo workspaces (docs/plan-branches.md, "Multi-repo workspaces"): a
//! workspace root that is not itself in a Git repo but holds several. Each
//! repo a plan touches gets its own plan branch and plan worktree; the plan
//! root and every isolated worker root mirror the workspace, with links to
//! the user's checkouts (or the plan worktrees) for repos outside the plan,
//! so relative references such as `file:../lib` keep resolving.

use crate::disk::CheckoutError;
use crate::prepare::{self, Access};
use crate::{base_branch_attention_id, worktrees, Daemon, DaemonError};
use sambl_wire::*;
use std::path::{Path, PathBuf};

/// How many levels below a non-Git root repos are looked for.
pub(crate) const REPO_SCAN_DEPTH: usize = 2;

/// Prefix of the rejection `worker repo add` returns while the repo waits
/// for a base branch; `sambl worker repo add` keeps retrying on it.
pub(crate) const WAITING_FOR_BASE: &str = "Waiting for a base branch";

/// A workspace repo path: `/`-separated, relative, without `./` or slashes
/// at either end. `""` is a single-repo workspace's own repo.
pub(crate) fn normalize_repo(repo: &str) -> String {
    let repo = repo.trim().replace('\\', "/");
    let mut repo = repo.trim_matches('/');
    while let Some(rest) = repo.strip_prefix("./") {
        repo = rest.trim_start_matches('/');
    }
    if repo == "." { "" } else { repo }.to_string()
}

/// `root` joined with the `/`-separated relative `rel`.
pub(crate) fn join_rel(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

pub(crate) fn repo_list(repos: &[String]) -> String {
    if repos.is_empty() {
        "none".into()
    } else {
        repos.join(", ")
    }
}

impl Daemon {
    pub(crate) fn run_of(&self, run_id: &RunId) -> Result<Run, DaemonError> {
        self.journal
            .runs()?
            .into_iter()
            .find(|run| run.id == *run_id)
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))
    }

    /// The repos of a multi-repo root: the discovery cached on the run, else
    /// a fresh scan. Empty for a root inside a Git repo, a root without any
    /// repo, and a run without a root.
    pub(crate) fn workspace_repos(&self, run: &Run) -> Vec<String> {
        if let Some(repos) = &run.workspace_repos {
            return repos.clone();
        }
        let root = Path::new(&run.root);
        if run.root.trim().is_empty() || !root.is_dir() || worktrees::toplevel(root).is_some() {
            return Vec::new();
        }
        self.discover_workspace(run).repos
    }

    /// Scan `run`'s root for repos within the daemon's scan budget. A scan
    /// that hits the budget keeps what it found and logs a warning;
    /// [`Self::report_discovery`] raises the attention item.
    pub(crate) fn discover_workspace(&self, run: &Run) -> worktrees::RepoDiscovery {
        let discovery = worktrees::discover_repos_within(
            Path::new(&run.root),
            REPO_SCAN_DEPTH,
            self.repo_scan_budget,
        );
        if discovery.cut_short {
            tracing::warn!(
                run = %run.id.0,
                root = %run.root,
                visited = discovery.visited,
                repos = %repo_list(&discovery.repos),
                "repo discovery cut short"
            );
        }
        discovery
    }

    /// Replace the limits on repo discovery scans (tests, harnesses).
    pub fn set_repo_scan_budget(&mut self, budget: worktrees::ScanBudget) {
        self.repo_scan_budget = budget;
    }

    /// Raise a `discovery-cut-short` item for a scan that hit its budget,
    /// or clear it once a scan completes.
    pub(crate) fn report_discovery(
        &mut self,
        run_id: &RunId,
        discovery: &worktrees::RepoDiscovery,
    ) -> Result<Vec<u64>, DaemonError> {
        let id = discovery_cut_short_attention_id(run_id);
        if !discovery.cut_short {
            return self.clear_attention(&id);
        }
        if self.journal.attention()?.iter().any(|item| item.id == id) {
            return Ok(Vec::new());
        }
        let run = self.run_of(run_id)?;
        let budget = self.repo_scan_budget;
        let seq = self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id,
                label: format!(
                    "Repo discovery in {} was cut short after {} folders (limit {} folders or {} s) and kept the {} repos found ({}). Use a smaller root, or name each stage's repos with `sambl plan add --repos`",
                    run.root,
                    discovery.visited,
                    budget.max_dirs,
                    budget.max_time.as_secs_f64(),
                    discovery.repos.len(),
                    repo_list(&discovery.repos),
                ),
                run_id: Some(run_id.clone()),
                kind: Some(ATTENTION_DISCOVERY_CUT_SHORT.into()),
                ..Default::default()
            },
        })?;
        Ok(vec![seq])
    }

    /// Whether `run`'s root is a multi-repo workspace root with at least one
    /// discovered repo.
    pub(crate) fn is_multi_repo(&self, run: &Run) -> bool {
        !self.workspace_repos(run).is_empty()
    }

    /// The user's checkout of workspace repo `rel`: the toplevel of the root
    /// for `""` (single-repo), else `<root>/<rel>`.
    pub(crate) fn repo_dir(run: &Run, rel: &str) -> Option<PathBuf> {
        if rel.is_empty() {
            return worktrees::toplevel(Path::new(&run.root)).map(|(top, _)| top);
        }
        let dir = join_rel(Path::new(&run.root), rel);
        dir.is_dir().then_some(dir)
    }

    /// Where the plan worktree of `rel` lives: its relative path below the
    /// plan root (the plan root itself for a single-repo workspace).
    pub(crate) fn plan_repo_worktree_path(&self, run_id: &RunId, rel: &str) -> PathBuf {
        join_rel(&self.plan_worktree_path(run_id), rel)
    }

    /// Discover the repos of a non-Git root again (at each dispatch) and
    /// journal a change ([`prepare::refresh_workspace_repos`]).
    pub(crate) fn refresh_workspace_repos(
        &mut self,
        run_id: &RunId,
    ) -> Result<Vec<u64>, DaemonError> {
        crate::prepare::refresh_workspace_repos(self, run_id)
    }

    /// Journal what a scan of `run`'s root found, if it changed. A root
    /// without any repo raises a `no-repos` item: the plan runs in the root
    /// itself, without a plan branch.
    pub(crate) fn record_discovery(
        &mut self,
        run: &Run,
        discovery: worktrees::RepoDiscovery,
    ) -> Result<Vec<u64>, DaemonError> {
        let run_id = &run.id;
        let root = Path::new(&run.root);
        let mut repos = discovery.repos.clone();
        if discovery.cut_short {
            // A partial scan doesn't forget repos an earlier scan found.
            for rel in run.workspace_repos.iter().flatten() {
                if !repos.contains(rel) && join_rel(root, rel).join(".git").exists() {
                    repos.push(rel.clone());
                }
            }
            repos.sort();
        }
        let mut seqs = self.report_discovery(run_id, &discovery)?;
        if run.workspace_repos.as_ref() != Some(&repos) {
            tracing::info!(run = %run_id.0, repos = %repo_list(&repos), "workspace repos discovered");
            seqs.push(self.journal.append(&Event::RunReposDiscovered {
                run_id: run_id.clone(),
                repos: repos.clone(),
            })?);
        }
        let id = no_repos_attention_id(run_id);
        if !repos.is_empty() || discovery.cut_short {
            // A cut-short scan says so in its own item.
            seqs.extend(self.clear_attention(&id)?);
        } else if !self.journal.attention()?.iter().any(|item| item.id == id) {
            seqs.push(self.journal.append(&Event::AttentionUpserted {
                item: AttentionItem {
                    id,
                    label: format!(
                        "No Git repository found in {} (searched {REPO_SCAN_DEPTH} levels deep): workers run in the folder itself, without a plan branch",
                        run.root
                    ),
                    run_id: Some(run_id.clone()),
                    kind: Some(ATTENTION_NO_REPOS.into()),
                    ..Default::default()
                },
            })?);
        }
        Ok(seqs)
    }

    /// Normalized `repos` for a stage of `run_id`. In a multi-repo workspace
    /// each must be a discovered repo; elsewhere none may be named.
    pub(crate) fn checked_stage_repos(
        &self,
        run_id: &RunId,
        repos: &[String],
    ) -> Result<Vec<String>, DaemonError> {
        let mut out: Vec<String> = Vec::new();
        for repo in repos.iter().map(|repo| normalize_repo(repo)) {
            if !out.contains(&repo) {
                out.push(repo);
            }
        }
        out.retain(|repo| !repo.is_empty());
        if out.is_empty() {
            return Ok(out);
        }
        let run = self.run_of(run_id)?;
        let known = self.workspace_repos(&run);
        if known.is_empty() {
            return Err(DaemonError::Rejected(format!(
                "{} is not a multi-repo workspace; a stage names repos only when the root holds several",
                run.root
            )));
        }
        if let Some(unknown) = out.iter().find(|repo| !known.contains(repo)) {
            return Err(DaemonError::Rejected(format!(
                "{unknown} is not a Git repository of the workspace {} (found: {})",
                run.root,
                repo_list(&known)
            )));
        }
        out.sort();
        Ok(out)
    }

    /// The repos a stage works in: its own declaration, else the plan's
    /// repos, else (while the plan has none) every discovered repo.
    pub(crate) fn stage_repos(&self, run: &Run, stage: &Stage) -> Vec<String> {
        if !stage.repos.is_empty() {
            return stage.repos.clone();
        }
        if !run.branches.is_empty() {
            let mut repos: Vec<String> =
                run.branches.iter().map(|plan| plan.repo.clone()).collect();
            repos.sort();
            return repos;
        }
        self.workspace_repos(run)
    }

    /// The repos an attempt of `stage_id` needs when `run` is a multi-repo
    /// plan on plan branches; `None` for single-repo and legacy plans.
    pub(crate) fn multi_repo_stage(
        &self,
        run: &Run,
        stage_id: &StageId,
        except: Option<&str>,
    ) -> Result<Option<Vec<String>>, DaemonError> {
        if !self.is_multi_repo(run) || !self.uses_plan_branch(run, except)? {
            return Ok(None);
        }
        let stage = self.stage_for_run(&run.id, stage_id)?;
        Ok(Some(self.stage_repos(run, &stage)))
    }

    /// [`Self::multi_repo_stage`] for the stage of `attempt_id`.
    pub(crate) fn multi_repo_attempt(
        &self,
        run_id: &RunId,
        attempt_id: &str,
    ) -> Result<Option<Vec<String>>, DaemonError> {
        let run = self.run_of(run_id)?;
        let Some(attempt) = self
            .journal
            .attempts()?
            .into_iter()
            .find(|attempt| attempt.id == attempt_id)
        else {
            return Ok(None);
        };
        self.multi_repo_stage(&run, &attempt.stage_id, Some(attempt_id))
    }

    /// Raise (or refresh) the `base-branch` item of `run_id`'s `repo`. A
    /// worker waiting on it (`worker repo add`) is named on the item.
    pub(crate) fn upsert_base_branch_item(
        &mut self,
        run_id: &RunId,
        repo: &str,
        reason: &str,
        candidates: Vec<BaseCandidate>,
        stage_id: Option<&StageId>,
        worker: Option<(&str, &AgentId)>,
    ) -> Result<Vec<u64>, DaemonError> {
        let id = base_branch_attention_id(run_id, repo);
        let attempt_id = worker.map(|(attempt, _)| attempt.to_string());
        let agent_id = worker.map(|(_, agent)| agent.clone());
        let unchanged = self.journal.attention()?.iter().any(|item| {
            item.id == id
                && item.label == reason
                && item.base_candidates == candidates
                && item.attempt_id == attempt_id
        });
        if unchanged {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id,
                label: reason.to_string(),
                run_id: Some(run_id.clone()),
                kind: Some(ATTENTION_BASE_BRANCH.into()),
                stage_id: stage_id.cloned(),
                attempt_id,
                agent_id,
                repo: Some(repo.to_string()),
                base_candidates: candidates,
                ..Default::default()
            },
        })?])
    }

    /// [`prepare::sync_plan_mirror`] at the plan root `root`, for the workspace
    /// repos `repos`.
    pub(crate) fn link_plan_mirror(run: &Run, root: &Path, repos: &[String]) -> Result<(), String> {
        std::fs::create_dir_all(root)
            .map_err(|error| format!("create {}: {error}", root.display()))?;
        for rel in repos {
            let link = join_rel(root, rel);
            if std::fs::symlink_metadata(&link).is_ok() {
                continue;
            }
            let Some(target) = Self::repo_dir(run, rel) else {
                continue;
            };
            worktrees::link_dir(&target, &link)?;
        }
        Ok(())
    }

    /// Link every workspace repo (of `known`) outside `stage_repos` into the
    /// isolated worker mirror at `root`: to the plan worktree for plan repos,
    /// else to the user's checkout.
    pub(crate) fn link_worker_mirror(
        run: &Run,
        known: &[String],
        root: &Path,
        stage_repos: &[String],
    ) -> Result<(), String> {
        for rel in known {
            if stage_repos.contains(rel) {
                continue;
            }
            let link = join_rel(root, rel);
            if std::fs::symlink_metadata(&link).is_ok() {
                continue;
            }
            let plan = run
                .branches
                .iter()
                .find(|plan| plan.repo == *rel)
                .map(|plan| PathBuf::from(&plan.worktree))
                .filter(|path| path.exists());
            let Some(target) = plan.or_else(|| Self::repo_dir(run, rel)) else {
                continue;
            };
            worktrees::link_dir(&target, &link)?;
        }
        Ok(())
    }

    /// `worker done` of a succeeded multi-repo attempt. A worker in the plan
    /// worktrees must leave every one of them clean. An isolated worker's
    /// checkouts are all checked first, then each is merged into its plan
    /// branch inside its plan worktree; a retry skips repos already merged.
    pub(crate) fn land_multi_repo_attempt(
        &self,
        attempt: &StageAttempt,
        checkout: &AttemptWorktree,
    ) -> Result<(), DaemonError> {
        let reject = DaemonError::Rejected;
        let run = self.run_of(&attempt.run_id)?;
        let plan_of = |rel: &str| {
            run.branches
                .iter()
                .find(|plan| plan.repo == rel)
                .cloned()
                .ok_or_else(|| reject(format!("the plan branch of {rel} is not recorded")))
        };
        if checkout.in_plan_worktree() {
            for plan in &run.branches {
                let path = Path::new(&plan.worktree);
                if path.exists() && !worktrees::is_clean(path).map_err(reject)? {
                    return Err(reject(format!(
                        "plan checkout {} ({}) has uncommitted changes; commit them on {} before finishing",
                        plan.worktree, plan.repo, plan.plan_branch
                    )));
                }
            }
            return Ok(());
        }
        let mut pending = Vec::new();
        for repo in &checkout.repos {
            let plan = plan_of(&repo.repo)?;
            let plan_worktree = PathBuf::from(&plan.worktree);
            let path = PathBuf::from(&repo.path);
            let registered =
                path.exists() && worktrees::is_registered(&plan_worktree, &path).map_err(reject)?;
            if registered {
                if !worktrees::is_clean(&path).map_err(reject)? {
                    return Err(reject(format!(
                        "worker checkout of {} ({}) has uncommitted changes; commit them in every repo before finishing. Nothing was merged",
                        repo.repo, repo.path
                    )));
                }
                pending.push((repo, plan, plan_worktree, path));
            } else if !(worktrees::branch_exists(&plan_worktree, &checkout.branch)
                && worktrees::is_merged_into(&plan_worktree, &checkout.branch, &plan.plan_branch))
            {
                return Err(reject(format!(
                    "the worker checkout of {} disappeared before {} was merged into {}: {}",
                    repo.repo, checkout.branch, plan.plan_branch, repo.path
                )));
            }
        }
        for (repo, plan, plan_worktree, path) in pending {
            if worktrees::is_merged_into(&path, "HEAD", &plan.plan_branch) {
                continue;
            }
            worktrees::merge_branch_into(
                &plan_worktree,
                &plan.plan_branch,
                &path,
                &checkout.branch,
            )
            .map_err(|error| {
                reject(format!(
                    "{}: {}",
                    repo.repo,
                    self.explain_dirty_plan(attempt, &plan.worktree, error)
                ))
            })?;
        }
        Ok(())
    }

    /// Whether every repo checkout of a finished isolated multi-repo attempt
    /// is merged into its plan branch by the daemon and already removed:
    /// its completion just wasn't recorded.
    pub(crate) fn multi_repo_attempt_landed(&self, run: &Run, checkout: &AttemptWorktree) -> bool {
        let mut daemon_merge = false;
        for repo in &checkout.repos {
            let Some(plan) = run.branches.iter().find(|plan| plan.repo == repo.repo) else {
                return false;
            };
            let Some(dir) = Self::repo_dir(run, &repo.repo) else {
                return false;
            };
            if !worktrees::branch_exists(&dir, &checkout.branch)
                || !worktrees::is_merged_into(&dir, &checkout.branch, &plan.plan_branch)
                || worktrees::is_registered(&dir, Path::new(&repo.path)).unwrap_or(true)
            {
                return false;
            }
            daemon_merge |=
                worktrees::merged_by_daemon_into(&dir, &checkout.branch, &plan.plan_branch);
        }
        daemon_merge
    }

    /// `sambl worker repo add <rel>`: give a running worker's attempt another
    /// workspace repo. The daemon creates the repo's plan branch and plan
    /// worktree (replacing the plan root's link to the user checkout) and,
    /// for an isolated worker, a worker worktree in its mirror. While the
    /// repo has no settled base branch, a `base-branch` item names the
    /// worker and the call is refused with [`WAITING_FOR_BASE`]; the CLI
    /// retries until the base is chosen. Inline; a serving daemon runs
    /// [`worker_repo_add`] with the lock taken per look.
    pub(crate) fn worker_repo_add(
        &mut self,
        run_id: &RunId,
        attempt_id: &str,
        agent_id: &AgentId,
        repo: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        worker_repo_add(self, run_id, attempt_id, agent_id, repo)
    }

    /// The checkout part of a multi-repo worker's brief.
    pub(crate) fn multi_repo_brief(
        &self,
        attempt: &StageAttempt,
        checkout: &AttemptWorktree,
    ) -> String {
        let plan = checkout.plan_branch.as_deref().unwrap_or_default();
        let run = self.run_of(&attempt.run_id).ok();
        let mut text = format!(
            "Work only on this stage. This is a multi-repo workspace: `{}` mirrors the workspace root, with one folder per repo at its relative path. The user's checkouts and their uncommitted changes are not included.\n",
            checkout.path
        );
        let in_plan = checkout.in_plan_worktree();
        text.push_str(if in_plan {
            "Repos in this stage (plan checkouts, directly on the plan branch):\n"
        } else {
            "Repos in this stage (your worktrees):\n"
        });
        for repo in &checkout.repos {
            text.push_str(&format!(
                "- `{}` at `{}` on `{}`, from the plan branch `{plan}` at {}\n",
                repo.repo, repo.path, checkout.branch, repo.forked_from
            ));
        }
        if checkout.recycled {
            text.push_str("These checkouts were recycled from an earlier worker of this plan: ignored files such as `node_modules` and build caches were kept.");
            // With setup commands Sambl already reinstalled what changed.
            text.push_str(if attempt.setup.is_empty() {
                " Reinstall dependencies if a lockfile changed.\n"
            } else {
                "\n"
            });
        }
        let linked: Vec<String> = run
            .as_ref()
            .map(|run| self.workspace_repos(run))
            .unwrap_or_default()
            .into_iter()
            .filter(|rel| !checkout.repos.iter().any(|repo| repo.repo == *rel))
            .collect();
        if !linked.is_empty() {
            text.push_str(&format!(
                "Linked repos, outside this plan: {}. They are links to other checkouts so relative references (`file:../x`) resolve; do not edit them.\n",
                linked.iter().map(|rel| format!("`{rel}`")).collect::<Vec<_>>().join(", ")
            ));
        }
        text.push_str(
            "To change another repo, run `sambl worker repo add <rel-path>`: the daemon creates its plan branch and a checkout at its path in this folder, and runs the repo's setup command there if the workspace has one. It may wait until the user chooses a base branch.\n",
        );
        if in_plan {
            text.push_str(&format!(
                "Commit all intended changes in every repo on `{plan}` before reporting success; nothing is merged for you, and a plan checkout with uncommitted changes is refused.\n"
            ));
        } else {
            text.push_str(&format!(
                "Commit all intended changes in every repo on `{}` before reporting success. The daemon merges each repo's branch into its plan branch `{plan}` (never into the user's checkout) and removes the checkouts only after clean merges.\n",
                checkout.branch
            ));
        }
        text.push_str("Never create or remove Git worktrees or branches yourself.\n");
        text
    }
}

/// [`Daemon::worker_repo_add`], written against [`Access`]: journal reads
/// and appends are short looks, and the repo scan, base resolution, plan
/// branch and worktree, the disk check (and the sweep it may run), the
/// worker worktree and the mirror relinks run between them. Serving, it
/// holds the Git operations lock (`http`), so a resend or a second
/// `worker repo add` waits for this one and then finds the repo added.
/// The new checkout's path is reserved while it is made, so no sweep
/// claims it and no dispatch recycles the mirror around it.
pub(crate) fn worker_repo_add<A: Access>(
    d: &mut A,
    run_id: &RunId,
    attempt_id: &str,
    agent_id: &AgentId,
    repo: &str,
) -> Result<Vec<u64>, DaemonError> {
    let reject = DaemonError::Rejected;
    let attempt = d.with(|d| d.worker_attempt(run_id, attempt_id, agent_id))?;
    let rel = normalize_repo(repo);
    let mut seqs = prepare::refresh_workspace_repos(d, run_id)?;
    let (run, known) = d.with(|d| -> Result<_, DaemonError> {
        let run = d.run_of(run_id)?;
        let known = d.workspace_repos(&run);
        Ok((run, known))
    })?;
    if known.is_empty() {
        return Err(reject(format!(
            "{} is not a multi-repo workspace; your checkout already holds its repo",
            run.root
        )));
    }
    if rel.is_empty() || !known.contains(&rel) {
        return Err(reject(format!(
            "{rel:?} is not a Git repository of the workspace {} (found: {})",
            run.root,
            repo_list(&known)
        )));
    }
    let Some(checkout) = Daemon::plan_checkout(&attempt)
        .filter(|checkout| !checkout.repos.is_empty())
        .cloned()
    else {
        return Err(reject(format!(
            "attempt {attempt_id} has no multi-repo checkout to add {rel} to"
        )));
    };
    if checkout.repos.iter().any(|known| known.repo == rel) {
        seqs.extend(d.with(|d| d.repo_add_setup(attempt_id, &rel))?);
        return Ok(seqs);
    }
    let dir = Daemon::repo_dir(&run, &rel)
        .ok_or_else(|| reject(format!("repo {rel} is missing from the workspace")))?;
    if !run.branches.iter().any(|plan| plan.repo == rel) {
        if let crate::BaseResolution::Needed { reason, candidates } =
            prepare::resolve_base(d, &run, &rel, &dir).map_err(reject)?
        {
            let label = format!(
                "{reason}. Worker {} ({attempt_id}) is waiting for it",
                agent_id.0
            );
            d.with(|d| {
                d.upsert_base_branch_item(
                    run_id,
                    &rel,
                    &label,
                    candidates,
                    Some(&attempt.stage_id),
                    Some((attempt_id, agent_id)),
                )
            })?;
            // The CLI retries on this prefix.
            debug_assert!(reason.starts_with(WAITING_FOR_BASE), "{reason}");
            return Err(reject(format!(
                "{reason}. The user was asked; `sambl worker repo add {rel}` succeeds once it is chosen"
            )));
        }
    }
    let plan = prepare::ensure_repo_plan_branch(d, run_id, &rel)
        .map_err(|error| reject(error.to_string()))?;
    prepare::sync_plan_mirror(d, run_id).map_err(reject)?;
    let plan_worktree = PathBuf::from(&plan.worktree);
    let fork = worktrees::rev_parse(&plan_worktree, &plan.plan_branch).map_err(reject)?;
    let (added, made) = if checkout.in_plan_worktree() {
        let added = AttemptRepo {
            repo: rel.clone(),
            path: plan.worktree.clone(),
            forked_from: fork,
        };
        (added, None)
    } else {
        let path = join_rel(Path::new(&checkout.path), &rel);
        d.with(|d| d.reserve_new_checkout(&path)).map_err(reject)?;
        let created = create_repo_checkout(
            d,
            run_id,
            &dir,
            &plan_worktree,
            &path,
            &checkout.branch,
            &fork,
        );
        if let Err(error) = created {
            d.with(|d| d.release(std::slice::from_ref(&path)));
            return Err(error);
        }
        let added = AttemptRepo {
            repo: rel.clone(),
            path: path.to_string_lossy().into_owned(),
            forked_from: fork,
        };
        (added, Some(path))
    };
    let others = d.with(|d| -> Result<_, DaemonError> {
        let recorded = record_added_repo(d, attempt_id, agent_id, &checkout, added, made.is_some());
        if let Some(path) = &made {
            d.release(std::slice::from_ref(path));
        }
        seqs.extend(recorded?);
        seqs.extend(d.clear_attention(&base_branch_attention_id(run_id, &rel))?);
        // Other isolated workers of the plan now see the plan worktree
        // instead of the user's checkout.
        let mut others = Vec::new();
        for other in d.journal.attempts()? {
            let Some(mirror) = Daemon::plan_checkout(&other) else {
                continue;
            };
            if other.run_id != *run_id
                || other.id == attempt_id
                || mirror.in_plan_worktree()
                || mirror.repos.is_empty()
                || !matches!(
                    other.status,
                    AttemptStatus::Created | AttemptStatus::Running
                )
            {
                continue;
            }
            others.push(join_rel(Path::new(&mirror.path), &rel));
        }
        Ok(others)
    })?;
    for link in others {
        if worktrees::unlink_if_link(&link).unwrap_or(false) {
            if let Err(error) = worktrees::link_dir(&plan_worktree, &link) {
                tracing::warn!(path = %link.display(), %error, "worker mirror relink failed");
            }
        }
    }
    tracing::info!(run = %run_id.0, attempt = attempt_id, repo = %rel, "worker repo added");
    // Its dependencies are installed before the worker gets it.
    seqs.extend(d.with(|d| d.repo_add_setup(attempt_id, &rel))?);
    Ok(seqs)
}

/// The worker worktree of an added repo at `path` (in the worker's mirror),
/// on the worker's `branch` from the plan tip `fork`, once the disk keeps
/// its reserve after it (sweeping first when short, between looks).
fn create_repo_checkout<A: Access>(
    d: &mut A,
    run_id: &RunId,
    repo: &Path,
    plan_worktree: &Path,
    path: &Path,
    branch: &str,
    fork: &str,
) -> Result<(), DaemonError> {
    let reject = DaemonError::Rejected;
    prepare::ensure_disk_space(d, run_id, Some((plan_worktree, fork)))
        .map_err(|shortage| reject(CheckoutError::LowDisk(shortage).to_string()))?;
    worktrees::unlink_if_link(path).map_err(reject)?;
    if path.exists() {
        return Err(reject(format!(
            "{} already exists and is not a link; nothing was created",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| reject(format!("create {}: {error}", parent.display())))?;
    }
    // Tests hold a repo add here, in its Git work.
    #[cfg(test)]
    prepare::test_gate::pass(repo);
    #[cfg(not(test))]
    let _ = repo;
    worktrees::create_from(plan_worktree, path, branch, fork).map_err(reject)
}

/// Journal `added` into the checkout of `attempt_id`, unless the attempt
/// ended or its checkout changed while the repo was added. A worker
/// worktree made (`made`) for an attempt that ended is still recorded, so
/// the sweep removes it with the rest of the attempt's checkout; the
/// worker is told its attempt ended.
fn record_added_repo(
    d: &mut Daemon,
    attempt_id: &str,
    agent_id: &AgentId,
    before: &AttemptWorktree,
    added: AttemptRepo,
    made: bool,
) -> Result<Vec<u64>, DaemonError> {
    let reject = DaemonError::Rejected;
    let attempt = d
        .journal
        .attempt(attempt_id)?
        .ok_or_else(|| reject(format!("unknown attempt {attempt_id}")))?;
    let live = attempt.agent_id.as_ref() == Some(agent_id)
        && matches!(
            attempt.status,
            AttemptStatus::Created | AttemptStatus::Running
        );
    let Some(current) = Daemon::plan_checkout(&attempt)
        .filter(|current| crate::disk::same_path(Path::new(&current.path), Path::new(&before.path)))
        .cloned()
    else {
        return Err(reject(format!(
            "the checkout of attempt {attempt_id} changed while {} was added; {} was not recorded",
            added.repo, added.path
        )));
    };
    let mut seqs = Vec::new();
    if (live || made) && !current.repos.iter().any(|known| known.repo == added.repo) {
        let rel = added.repo.clone();
        // Its stage base: the plan tip it was checked out at.
        let start = AttemptStartCommit {
            repo: rel.clone(),
            commit: added.forked_from.clone(),
        };
        let mut updated = current;
        updated.repos.push(added);
        updated.repos.sort_by(|a, b| a.repo.cmp(&b.repo));
        seqs.push(d.journal.append(&Event::AttemptCheckoutPrepared {
            attempt_id: attempt_id.into(),
            worktree: updated,
        })?);
        if live && attempt.started_at.is_some() {
            seqs.push(d.journal.append(&Event::AttemptStartCommits {
                attempt_id: attempt_id.into(),
                commits: vec![start],
            })?);
        }
        if !live {
            tracing::info!(attempt = attempt_id, repo = %rel, "repo added to an attempt that ended meanwhile; left for the sweep");
        }
    }
    if !live {
        // The same refusals a worker of an ended attempt gets elsewhere.
        d.worker_attempt(&attempt.run_id, attempt_id, agent_id)?;
    }
    Ok(seqs)
}

/// A finished multi-repo attempt of a stage that is not done (see
/// [`partially_merged_stages`]).
pub(crate) struct UnfinishedAttempt {
    pub stage_title: String,
    pub attempt_id: String,
    pub started_at: Option<String>,
    pub branch: String,
    pub repos: Vec<String>,
}

/// Landing reasons for stages merged into the plan branches of only some of
/// their repos: `worker done` merged repo by repo and stopped at a conflict,
/// then the stage failed or was skipped. Landing would ship half of it.
/// Only the attempt's own merges count (made after it started), not those
/// of an earlier stage that reused its branch (made by the time it started).
pub(crate) fn partially_merged_stages(run: &Run, unfinished: &[UnfinishedAttempt]) -> Vec<String> {
    let mut reasons = Vec::new();
    for attempt in unfinished {
        let started = attempt
            .started_at
            .as_deref()
            .and_then(|at| at.parse::<u64>().ok())
            .map_or(0, |ms| ms / 1000);
        let (mut merged, mut unmerged) = (Vec::new(), Vec::new());
        for rel in &attempt.repos {
            let (Some(plan), Some(dir)) = (
                run.branches.iter().find(|plan| plan.repo == *rel),
                Daemon::repo_dir(run, rel),
            ) else {
                continue;
            };
            if !worktrees::branch_exists(&dir, &attempt.branch) {
                continue;
            }
            if worktrees::daemon_merge_time(&dir, &attempt.branch, &plan.plan_branch)
                .is_some_and(|at| at > started)
            {
                merged.push(rel.as_str());
            }
            if !worktrees::is_merged_into(&dir, &attempt.branch, &plan.plan_branch) {
                unmerged.push(rel.as_str());
            }
        }
        if !merged.is_empty() && !unmerged.is_empty() {
            reasons.push(format!(
                "plan {}: stage '{}' is only partly merged: {} of attempt {} is in the plan branch of {} but not of {}; landing would ship half of it. Retry the stage (or merge the rest into those plan branches), then land again. Nothing was changed",
                run.id.0,
                attempt.stage_title,
                attempt.branch,
                attempt.attempt_id,
                merged.join(", "),
                unmerged.join(", ")
            ));
        }
    }
    reasons
}
