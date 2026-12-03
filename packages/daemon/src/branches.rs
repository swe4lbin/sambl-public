//! `RepoBranches`: the branches a plan could be based on, per repo of a
//! folder, workspace or run. Read-only and local: one `git for-each-ref` per
//! repo, and workflow reads only for the likely bases (the checked-out
//! branch, origin/HEAD, main/master and the integration branches). Nothing
//! is fetched.

use crate::{multirepo, worktrees, Daemon, DaemonError, INTEGRATION_BRANCHES, MAIN_BRANCHES};
use sambl_wire::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One line per ref: name, tip, committer date (unix, ISO), `*` when
/// checked out, symref target. NUL-separated.
const REF_FORMAT: &str = "%(refname)%00%(objectname)%00%(committerdate:unix)%00%(committerdate:iso-strict)%00%(HEAD)%00%(symref)";

struct Tip {
    sha: String,
    unix: i64,
    date: String,
}

impl Daemon {
    /// The branches of every repo of the folder, workspace or run given
    /// (exactly one).
    pub(crate) fn repo_branches(
        &self,
        root: Option<String>,
        workspace_id: Option<String>,
        run_id: Option<RunId>,
    ) -> Result<BranchListing, DaemonError> {
        let root = root.filter(|root| !root.trim().is_empty());
        let workspace_id = workspace_id.filter(|id| !id.trim().is_empty());
        let run_id = run_id.filter(|id| !id.0.trim().is_empty());
        let given = [root.is_some(), workspace_id.is_some(), run_id.is_some()];
        if given.iter().filter(|given| **given).count() != 1 {
            return Err(DaemonError::Rejected(
                "repo-branches needs exactly one of root, workspace_id or run_id".into(),
            ));
        }
        let runs = self.journal.runs()?;
        let (root, workspace_id, run) = if let Some(run_id) = run_id {
            let run = runs
                .iter()
                .find(|run| run.id == run_id)
                .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))?;
            let key = workspace_key(&run.root, &run.id);
            (run.root.clone(), Some(key), Some(run))
        } else if let Some(workspace_id) = workspace_id {
            let members: Vec<&Run> = runs
                .iter()
                .filter(|run| workspace_key(&run.root, &run.id) == workspace_id)
                .collect();
            if members.is_empty() {
                return Err(DaemonError::Rejected(format!(
                    "unknown workspace {workspace_id}"
                )));
            }
            let root = members
                .iter()
                .map(|run| run.root.clone())
                .find(|root| !root.trim().is_empty())
                .unwrap_or_default();
            (root, Some(workspace_id), None)
        } else {
            let root = root.unwrap_or_default().trim().to_string();
            let key = workspace_key(&root, &RunId(String::new()));
            let bound = runs
                .iter()
                .any(|run| workspace_key(&run.root, &run.id) == key);
            (root, bound.then_some(key), None)
        };
        if root.trim().is_empty() {
            return Err(DaemonError::Rejected(
                "the workspace has no folder to list branches in".into(),
            ));
        }
        let dir = Path::new(&root);
        if !dir.is_dir() {
            return Err(DaemonError::Rejected(format!(
                "root is not a directory: {root}"
            )));
        }
        let repos: Vec<(String, PathBuf)> = match worktrees::toplevel(dir) {
            Some((top, _)) => vec![(String::new(), top)],
            None => {
                let rels = match run {
                    Some(run) => self.workspace_repos(run),
                    None => worktrees::discover_repos(dir, multirepo::REPO_SCAN_DEPTH),
                };
                rels.into_iter()
                    .map(|rel| {
                        let path = multirepo::join_rel(dir, &rel);
                        (rel, path)
                    })
                    .collect()
            }
        };
        let workspace_bases = match &workspace_id {
            Some(key) => self
                .journal
                .workspace_settings()?
                .into_iter()
                .find(|settings| settings.workspace_id == *key)
                .map(|settings| settings.base_branches)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let base_of = |bases: &[RepoBase], rel: &str| {
            bases
                .iter()
                .find(|base| base.repo == rel)
                .map(|base| base.base_branch.clone())
        };
        let repos = repos
            .into_iter()
            .map(|(rel, path)| RepoBranchList {
                workspace_base: base_of(&workspace_bases, &rel),
                plan_base: run.and_then(|run| base_of(&run.base_branches, &rel)),
                setup_suggestion: crate::setup::suggestion(&path),
                ..list_repo(&path, &rel)
            })
            .collect();
        Ok(BranchListing {
            root,
            workspace_id,
            repos,
        })
    }
}

/// The branches of one repo checkout.
fn list_repo(path: &Path, rel: &str) -> RepoBranchList {
    let mut list = RepoBranchList {
        repo: rel.to_string(),
        path: path.display().to_string(),
        ..Default::default()
    };
    let refs =
        match worktrees::for_each_ref(path, REF_FORMAT, &["refs/heads", "refs/remotes/origin"]) {
            Ok(refs) => refs,
            Err(error) => {
                list.error = Some(error);
                return list;
            }
        };
    let mut local: Vec<(String, Tip)> = Vec::new();
    let mut remote: Vec<(String, Tip)> = Vec::new();
    for line in refs.lines() {
        let fields: Vec<&str> = line.split('\0').collect();
        let [name, sha, unix, date, head, symref] = fields[..] else {
            continue;
        };
        let tip = || Tip {
            sha: sha.to_string(),
            unix: unix.trim().parse().unwrap_or(0),
            date: date.to_string(),
        };
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            if head == "*" {
                list.checked_out = Some(branch.to_string());
            }
            local.push((branch.to_string(), tip()));
        } else if name == "refs/remotes/origin/HEAD" {
            list.origin_head = symref
                .strip_prefix("refs/remotes/origin/")
                .filter(|branch| !branch.is_empty())
                .map(str::to_string);
        } else if let Some(branch) = name.strip_prefix("refs/remotes/origin/") {
            remote.push((branch.to_string(), tip()));
        }
    }
    if list.checked_out.is_none() {
        // No local branch is checked out: HEAD is detached, or on a branch
        // without commits yet.
        list.checked_out = worktrees::current_branch(path);
        list.detached = list.checked_out.is_none();
    }
    let mut branches: Vec<(BranchInfo, i64)> = local
        .iter()
        .map(|(name, tip)| (name, tip, false))
        .chain(
            remote
                .iter()
                .filter(|(name, _)| !local.iter().any(|(known, _)| known == name))
                .map(|(name, tip)| (name, tip, true)),
        )
        .map(|(name, tip, remote_only)| {
            let info = BranchInfo {
                name: name.clone(),
                sha: tip.sha.clone(),
                committed_at: tip.date.clone(),
                remote_only,
                checked_out: !remote_only && list.checked_out.as_deref() == Some(name.as_str()),
                origin_head: list.origin_head.as_deref() == Some(name.as_str()),
                sambl_owned: name.starts_with("sambl/"),
                ..Default::default()
            };
            (info, tip.unix)
        })
        .collect();

    // The rules of the `base-branch` candidates: a safe checked-out branch
    // is the default; one that deploys makes the integration branches the
    // recommended bases.
    let (problem, current_deploys) = Daemon::checked_out_problem(
        path,
        list.checked_out.as_deref(),
        list.origin_head.as_deref(),
    );
    let mut deploys: HashMap<String, Vec<PushTrigger>> = HashMap::new();
    if let Some(current) = list
        .checked_out
        .as_deref()
        .filter(|branch| !branch.starts_with("sambl/"))
    {
        deploys.insert(current.to_string(), current_deploys.clone());
    }
    let top: Vec<&str> = INTEGRATION_BRANCHES
        .iter()
        .copied()
        .chain(list.origin_head.as_deref())
        .chain(MAIN_BRANCHES)
        .chain(list.checked_out.as_deref())
        .collect();
    for (branch, _) in &mut branches {
        let name = branch.name.as_str();
        if problem.is_none() {
            branch.recommended = branch.checked_out;
        } else if !current_deploys.is_empty() && !branch.remote_only {
            branch.recommended = INTEGRATION_BRANCHES.contains(&name);
        }
        if !top.contains(&name) {
            continue;
        }
        let triggers = deploys.entry(name.to_string()).or_insert_with(|| {
            let rev = if branch.remote_only {
                format!("refs/remotes/origin/{name}")
            } else {
                format!("refs/heads/{name}")
            };
            Daemon::deploying_triggers(path, &rev, name)
        });
        branch.warning = Daemon::deploy_warning(name, triggers);
        branch.deploy_triggers = Some(triggers.clone());
    }
    branches.sort_by(|(a, a_unix), (b, b_unix)| {
        (a.sambl_owned, !a.recommended, a.remote_only)
            .cmp(&(b.sambl_owned, !b.recommended, b.remote_only))
            .then_with(|| b_unix.cmp(a_unix))
            .then_with(|| a.name.cmp(&b.name))
    });
    list.branches = branches.into_iter().map(|(branch, _)| branch).collect();
    list
}
