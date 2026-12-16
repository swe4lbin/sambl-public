//! The plan base of a check's repos (`SAMBL_BASE_<REPO>`, `SAMBL_BASE`): per
//! repo, the merge-base of the checked commit and the plan's base branch, so
//! a change-only test script can diff `<base>..HEAD` the same way on this PC
//! and on a check host, where each repo is a detached snapshot commit in a
//! mirror with no branches.
//!
//! `<REPO>` is the repo's workspace-relative path in upper case with
//! anything but letters and digits as `_` (`acme-booking` ->
//! `SAMBL_BASE_ACME_BOOKING`). `SAMBL_BASE` is the base of the check's only
//! repo, or of the repo a command runs in. A base Sambl does not know (no
//! plan branch, Git cannot answer, a host without the commit) leaves its
//! variable unset, never empty; one inherited from the daemon's own
//! environment never reaches a check command.
//!
//! Every check command also gets `SAMBL_CHECK_LEVEL` (`LEVEL_VAR`): the
//! testing level the check runs at, `full` for Verify plan and
//! after-landing checks, so a test script can pick related tests.
//!
//! And `SAMBL_RELEASED_<REPO>` (`SAMBL_RELEASED` for the check's only repo
//! or the command's repo, named like the bases): the commit of the repo's
//! last release that went through (`ReleaseRecorded`), so a release train
//! script can skip a repo unchanged since it was released. A repo never
//! released leaves it unset; on a check host it is set only when that
//! commit is in the repo there.
//!
//! And `SAMBL_STAGE_BASE_<REPO>` (`SAMBL_STAGE_BASE` for the check's only
//! repo or the command's repo, named like the bases), for checks of a stage
//! attempt only: the commit the attempt started from in that repo
//! (`StageAttempt::start_commits`), so a script can skip a repo this stage
//! has not touched even when an earlier stage of the plan changed it
//! (`SAMBL_BASE_<REPO>` counts that change in every later stage). Verify
//! plan, after-landing and checks without an attempt leave it unset.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use sambl_wire::{AttemptStartCommit, AttemptWorktree};

use crate::worktrees;

/// A repo of a check and what its checked commit is compared with.
#[derive(Clone, Debug)]
pub(crate) struct BaseRef {
    /// Relative to the workspace root; "" = a single-repo checkout.
    pub repo: String,
    /// Its checkout in the check.
    pub dir: PathBuf,
    /// `refs/heads/<plan base branch>`; after landing, the base commit
    /// from before the landing; "" = no base known.
    pub rev: String,
}

/// A repo's plan base as resolved for one checked commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Base {
    pub repo: String,
    pub dir: PathBuf,
    /// The merge-base; `None` = unknown: its variable stays unset.
    pub commit: Option<String>,
}

/// A variable a step gets: name, commit, and the repo it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BaseVar {
    pub name: String,
    pub commit: String,
    pub repo: String,
}

/// The variable name of `repo`'s base: `SAMBL_BASE_<REPO>`; `None` for the
/// checkout's own repo (""), which only gets `SAMBL_BASE`.
pub(crate) fn var_name(repo: &str) -> Option<String> {
    named(BASE_VAR, repo)
}

/// The plain base variable, and the prefix of every repo's.
const BASE_VAR: &str = "SAMBL_BASE";
/// The plain released variable, and the prefix of every repo's.
pub(crate) const RELEASED_VAR: &str = "SAMBL_RELEASED";

/// `<prefix>_<REPO>`; `None` for "".
fn named(prefix: &str, repo: &str) -> Option<String> {
    let rel = repo.replace('\\', "/");
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        return None;
    }
    let tail: String = rel
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    Some(format!("{prefix}_{tail}"))
}

/// Whether `name` is one of these variables (`SAMBL_BASE`,
/// `SAMBL_BASE_*`), in any case: Windows names ignore it.
pub(crate) fn is_base_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper == "SAMBL_BASE" || upper.starts_with("SAMBL_BASE_")
}

/// The testing level a check command runs at (`hotfix`, `change-only`,
/// `affected`, `full`).
pub(crate) const LEVEL_VAR: &str = "SAMBL_CHECK_LEVEL";

/// The log line naming a check's level, next to the base lines.
pub(crate) fn describe_level(level: &str) -> String {
    format!("# {LEVEL_VAR}={level}\n")
}

/// Whether `name` is a released variable (`SAMBL_RELEASED`,
/// `SAMBL_RELEASED_*`), in any case.
pub(crate) fn is_released_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper == RELEASED_VAR || upper.starts_with("SAMBL_RELEASED_")
}

/// The plain stage base variable, and the prefix of every repo's.
pub(crate) const STAGE_BASE_VAR: &str = "SAMBL_STAGE_BASE";

/// Whether `name` is a stage base variable (`SAMBL_STAGE_BASE`,
/// `SAMBL_STAGE_BASE_*`), in any case.
pub(crate) fn is_stage_base_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper == STAGE_BASE_VAR || upper.starts_with("SAMBL_STAGE_BASE_")
}

/// The commits an attempt in `checkout` starts from, as its dispatch
/// recorded them (no Git): the plan tip each repo checkout was made at.
pub(crate) fn checkout_start_commits(checkout: &AttemptWorktree) -> Vec<AttemptStartCommit> {
    if checkout.repos.is_empty() {
        return checkout
            .forked_from
            .iter()
            .map(|commit| AttemptStartCommit {
                repo: String::new(),
                commit: commit.clone(),
            })
            .collect();
    }
    checkout
        .repos
        .iter()
        .map(|repo| AttemptStartCommit {
            repo: repo.repo.clone(),
            commit: repo.forked_from.clone(),
        })
        .collect()
}

/// Reading the HEAD of each repo of a checkout (a reused worker's, for its
/// next attempt), without the daemon lock.
#[derive(Clone, Debug)]
pub(crate) struct StartHeadsJob {
    /// The attempt that just finished in the checkout.
    pub attempt_id: String,
    /// Repo ("" = the checkout's own), its checkout.
    pub repos: Vec<(String, PathBuf)>,
}

impl StartHeadsJob {
    pub(crate) fn of(attempt_id: &str, checkout: &AttemptWorktree) -> Self {
        let repos = if checkout.repos.is_empty() {
            vec![(String::new(), PathBuf::from(&checkout.path))]
        } else {
            checkout
                .repos
                .iter()
                .map(|repo| (repo.repo.clone(), PathBuf::from(&repo.path)))
                .collect()
        };
        Self {
            attempt_id: attempt_id.to_string(),
            repos,
        }
    }

    /// Each repo's HEAD; one Git cannot read is left out.
    pub(crate) fn run(&self) -> Vec<AttemptStartCommit> {
        self.repos
            .iter()
            .filter_map(|(repo, dir)| {
                let commit = worktrees::rev_parse(dir, "HEAD").ok()?;
                Some(AttemptStartCommit {
                    repo: repo.clone(),
                    commit,
                })
            })
            .collect()
    }
}

/// The stage bases of a check's repos (`refs`): each repo's commit the
/// attempt started from; `None` = not recorded, its variable stays unset.
pub(crate) fn stage_bases(refs: &[BaseRef], starts: &[AttemptStartCommit]) -> Vec<Base> {
    let norm = |repo: &str| repo.replace('\\', "/").trim_matches('/').to_string();
    refs.iter()
        .map(|base| Base {
            repo: base.repo.clone(),
            dir: base.dir.clone(),
            commit: starts
                .iter()
                .find(|start| norm(&start.repo) == norm(&base.repo))
                .map(|start| start.commit.clone()),
        })
        .collect()
}

/// The stage base variables of a step, like [`step_vars`].
pub(crate) fn stage_vars(bases: &[Base], step_repo: &str, step_dir: &Path) -> Vec<BaseVar> {
    vars(STAGE_BASE_VAR, bases, step_repo, step_dir)
}

/// Log lines naming each repo's stage base (`attempt`: the attempt they
/// are the start of), after the base lines.
pub(crate) fn describe_stage(bases: &[Base], attempt: &str) -> String {
    bases
        .iter()
        .map(|base| {
            let name = named(STAGE_BASE_VAR, &base.repo).unwrap_or_else(|| STAGE_BASE_VAR.into());
            match &base.commit {
                Some(commit) => format!("# {name}={commit} (start of {attempt})\n"),
                None => format!(
                    "# {name} is not set: {attempt} has no start commit for {}\n",
                    label(&base.repo)
                ),
            }
        })
        .collect()
}

/// Base, released, stage base and level variables in this process's
/// environment: removed from every check command, so a nested daemon's
/// checks never see an outer check's.
pub(crate) fn inherited() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| {
            name.to_str().is_some_and(|name| {
                is_base_var(name)
                    || is_released_var(name)
                    || is_stage_base_var(name)
                    || name.eq_ignore_ascii_case(LEVEL_VAR)
            })
        })
        .collect()
}

/// A repo of a check and its last release (`SAMBL_RELEASED_<REPO>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Released {
    /// Relative to the workspace root; "" = a single-repo checkout.
    pub repo: String,
    /// Its checkout in the check.
    pub dir: PathBuf,
    pub commit: String,
    /// The release, for the log: "brief-9, 2 days ago".
    pub note: String,
}

/// The released variables of a step in `step_repo` run in `step_dir`, like
/// [`step_vars`].
pub(crate) fn released_vars(
    released: &[Released],
    step_repo: &str,
    step_dir: &Path,
) -> Vec<BaseVar> {
    let bases: Vec<Base> = released
        .iter()
        .map(|release| Base {
            repo: release.repo.clone(),
            dir: release.dir.clone(),
            commit: Some(release.commit.clone()),
        })
        .collect();
    vars(RELEASED_VAR, &bases, step_repo, step_dir)
}

/// Log lines naming each repo's last release, after the base lines.
pub(crate) fn describe_released(released: &[Released]) -> String {
    released
        .iter()
        .map(|release| {
            format!(
                "# {}={} (last release, {})\n",
                named(RELEASED_VAR, &release.repo).unwrap_or_else(|| RELEASED_VAR.into()),
                release.commit,
                release.note
            )
        })
        .collect()
}

/// Resolve `bases` for commits `at` gives (by repo; `None` = skip that
/// repo's base): the merge-base of that commit and the repo's `rev`.
/// Failures are lines for the log.
pub(crate) fn resolve(
    bases: &[BaseRef],
    at: impl Fn(&BaseRef) -> Option<String>,
) -> (Vec<Base>, Vec<String>) {
    let mut notes = Vec::new();
    let resolved = bases
        .iter()
        .map(|base| {
            let commit = at(base)
                .filter(|_| !base.rev.is_empty())
                .and_then(
                    |commit| match worktrees::merge_base(&base.dir, &commit, &base.rev) {
                        Ok(found) if !found.is_empty() => Some(found),
                        Ok(_) => {
                            notes.push(format!(
                                "{} has no merge-base with {}",
                                label(&base.repo),
                                shown_rev(&base.rev)
                            ));
                            None
                        }
                        Err(error) => {
                            notes.push(format!(
                                "no merge-base of {} and {}: {}",
                                label(&base.repo),
                                shown_rev(&base.rev),
                                error.lines().next().unwrap_or_default()
                            ));
                            None
                        }
                    },
                );
            Base {
                repo: base.repo.clone(),
                dir: base.dir.clone(),
                commit,
            }
        })
        .collect();
    (resolved, notes)
}

/// The variables of a step in `step_repo` ("" = none named) run in
/// `step_dir`: every known repo base, plus `SAMBL_BASE` for the check's
/// only repo, else the step's repo, else the one repo whose checkout holds
/// `step_dir`.
pub(crate) fn step_vars(bases: &[Base], step_repo: &str, step_dir: &Path) -> Vec<BaseVar> {
    vars(BASE_VAR, bases, step_repo, step_dir)
}

/// `step_vars` with `prefix` for the names.
fn vars(prefix: &str, bases: &[Base], step_repo: &str, step_dir: &Path) -> Vec<BaseVar> {
    let mut vars: Vec<BaseVar> = Vec::new();
    for base in bases {
        let (Some(name), Some(commit)) = (named(prefix, &base.repo), &base.commit) else {
            continue;
        };
        if vars.iter().any(|var| var.name == name) {
            continue;
        }
        vars.push(BaseVar {
            name,
            commit: commit.clone(),
            repo: base.repo.clone(),
        });
    }
    let own = if bases.len() == 1 {
        bases.first()
    } else if !step_repo.is_empty() {
        bases.iter().find(|base| base.repo == step_repo)
    } else {
        let inside: Vec<&Base> = bases
            .iter()
            .filter(|base| !base.repo.is_empty() && within(step_dir, &base.dir))
            .collect();
        (inside.len() == 1).then(|| inside[0])
    };
    if let Some(Base {
        repo,
        commit: Some(commit),
        ..
    }) = own
    {
        vars.push(BaseVar {
            name: prefix.into(),
            commit: commit.clone(),
            repo: repo.clone(),
        });
    }
    vars
}

/// Log lines naming each base, before a check's first command.
pub(crate) fn describe(refs: &[BaseRef], bases: &[Base], notes: &[String]) -> String {
    let mut text = String::new();
    for (base, rev) in bases.iter().zip(refs) {
        let name = var_name(&base.repo).unwrap_or_else(|| "SAMBL_BASE".into());
        match &base.commit {
            Some(commit) => text.push_str(&format!(
                "# {name}={commit} (merge-base of {} and {})\n",
                if base.repo.is_empty() {
                    "HEAD".to_string()
                } else {
                    format!("{}'s HEAD", base.repo)
                },
                shown_rev(&rev.rev)
            )),
            None if rev.rev.is_empty() => text.push_str(&format!(
                "# {name} is not set: {} has no plan base branch\n",
                label(&base.repo)
            )),
            None => text.push_str(&format!("# {name} is not set: its base is unknown\n")),
        }
    }
    for note in notes {
        text.push_str(&format!("# {note}\n"));
    }
    text
}

fn label(repo: &str) -> &str {
    if repo.is_empty() {
        "the repo"
    } else {
        repo
    }
}

fn shown_rev(rev: &str) -> &str {
    rev.strip_prefix("refs/heads/").unwrap_or(rev)
}

/// Whether `path` is `dir` or below it (case and slashes aside).
fn within(path: &Path, dir: &Path) -> bool {
    let norm = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/").to_lowercase();
        text.trim_end_matches('/').to_string()
    };
    let (path, dir) = (norm(path), norm(dir));
    path == dir || path.starts_with(&format!("{dir}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(repo: &str, dir: &str, commit: Option<&str>) -> Base {
        Base {
            repo: repo.into(),
            dir: PathBuf::from(dir),
            commit: commit.map(str::to_string),
        }
    }

    fn names(vars: &[BaseVar]) -> Vec<(String, String)> {
        vars.iter()
            .map(|var| (var.name.clone(), var.commit.clone()))
            .collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, commit)| (name.to_string(), commit.to_string()))
            .collect()
    }

    #[test]
    fn base_var_names_upper_case_the_repo_path_with_underscores() {
        assert_eq!(
            var_name("acme-booking").as_deref(),
            Some("SAMBL_BASE_ACME_BOOKING")
        );
        assert_eq!(var_name("acme-web").as_deref(), Some("SAMBL_BASE_ACME_WEB"));
        assert_eq!(
            var_name("acme-site").as_deref(),
            Some("SAMBL_BASE_ACME_SITE")
        );
        assert_eq!(
            var_name("apps/web.v2").as_deref(),
            Some("SAMBL_BASE_APPS_WEB_V2")
        );
        assert_eq!(
            var_name("apps\\Web 2").as_deref(),
            Some("SAMBL_BASE_APPS_WEB_2")
        );
        assert_eq!(var_name("åsa").as_deref(), Some("SAMBL_BASE__SA"));
        assert_eq!(var_name(""), None, "the root repo only gets SAMBL_BASE");
        assert!(is_base_var("SAMBL_BASE"));
        assert!(is_base_var("sambl_base_acme_web"));
        assert!(!is_base_var("SAMBL_BASEX"));
        assert!(!is_base_var("SAMBL_CHECK_ID"));
    }

    fn released(repo: &str, dir: &str, commit: &str) -> Released {
        Released {
            repo: repo.into(),
            dir: PathBuf::from(dir),
            commit: commit.into(),
            note: "brief-9, 2 days ago".into(),
        }
    }

    #[test]
    fn released_vars_are_named_like_the_bases() {
        let single = [released("", "C:/w/plan", "r0")];
        assert_eq!(
            names(&released_vars(&single, "", Path::new("C:/w/plan"))),
            pairs(&[("SAMBL_RELEASED", "r0")])
        );
        let both = [
            released("acme-booking", "C:/w/plan/acme-booking", "r1"),
            released("acme-web", "C:/w/plan/acme-web", "r2"),
        ];
        assert_eq!(
            names(&released_vars(&both, "", Path::new("C:/w/plan"))),
            pairs(&[
                ("SAMBL_RELEASED_ACME_BOOKING", "r1"),
                ("SAMBL_RELEASED_ACME_WEB", "r2")
            ])
        );
        assert_eq!(
            names(&released_vars(&both, "acme-web", Path::new("C:/w/plan"))),
            pairs(&[
                ("SAMBL_RELEASED_ACME_BOOKING", "r1"),
                ("SAMBL_RELEASED_ACME_WEB", "r2"),
                ("SAMBL_RELEASED", "r2")
            ])
        );
        assert!(is_released_var("SAMBL_RELEASED"));
        assert!(is_released_var("sambl_released_acme_web"));
        assert!(!is_released_var("SAMBL_RELEASEDX"));
        assert_eq!(
            describe_released(&both[..1]),
            "# SAMBL_RELEASED_ACME_BOOKING=r1 (last release, brief-9, 2 days ago)\n"
        );
    }

    fn start(repo: &str, commit: &str) -> AttemptStartCommit {
        AttemptStartCommit {
            repo: repo.into(),
            commit: commit.into(),
        }
    }

    #[test]
    fn stage_bases_are_the_attempts_start_commits_named_like_the_bases() {
        let refs = [
            BaseRef {
                repo: "acme-booking".into(),
                dir: PathBuf::from("C:/w/plan/acme-booking"),
                rev: "refs/heads/main".into(),
            },
            BaseRef {
                repo: "acme-web".into(),
                dir: PathBuf::from("C:/w/plan/acme-web"),
                rev: "refs/heads/main".into(),
            },
        ];
        // A repo the attempt has no start commit for stays unset.
        let bases = stage_bases(&refs, &[start("acme-booking", "s1")]);
        assert_eq!(bases[0].commit.as_deref(), Some("s1"));
        assert_eq!(bases[1].commit, None);
        assert_eq!(
            names(&stage_vars(&bases, "acme-booking", Path::new("C:/w/plan"))),
            pairs(&[
                ("SAMBL_STAGE_BASE_ACME_BOOKING", "s1"),
                ("SAMBL_STAGE_BASE", "s1")
            ])
        );
        assert_eq!(
            names(&stage_vars(&bases, "acme-web", Path::new("C:/w/plan"))),
            pairs(&[("SAMBL_STAGE_BASE_ACME_BOOKING", "s1")])
        );
        assert_eq!(
            describe_stage(&bases, "attempt-7"),
            "# SAMBL_STAGE_BASE_ACME_BOOKING=s1 (start of attempt-7)\n\
             # SAMBL_STAGE_BASE_ACME_WEB is not set: attempt-7 has no start commit for acme-web\n"
        );
        // A single-repo checkout: SAMBL_STAGE_BASE.
        let single = [BaseRef {
            repo: String::new(),
            dir: PathBuf::from("C:/w/plan"),
            rev: "refs/heads/main".into(),
        }];
        let bases = stage_bases(&single, &[start("", "s0")]);
        assert_eq!(
            names(&stage_vars(&bases, "", Path::new("C:/w/plan"))),
            pairs(&[("SAMBL_STAGE_BASE", "s0")])
        );
        assert_eq!(
            describe_stage(&bases, "attempt-3"),
            "# SAMBL_STAGE_BASE=s0 (start of attempt-3)\n"
        );
        assert!(is_stage_base_var("SAMBL_STAGE_BASE"));
        assert!(is_stage_base_var("sambl_stage_base_acme_web"));
        assert!(!is_stage_base_var("SAMBL_STAGE_BASEX"));
        assert!(!is_base_var("SAMBL_STAGE_BASE"));
    }

    #[test]
    fn a_checkouts_start_commits_are_its_recorded_forks() {
        let single = AttemptWorktree {
            path: "C:/w/plan".into(),
            branch: "sambl/plan/run-1".into(),
            forked_from: Some("f0".into()),
            plan_branch: Some("sambl/plan/run-1".into()),
            recycled: false,
            repos: Vec::new(),
            pending_removal: false,
        };
        assert_eq!(checkout_start_commits(&single), vec![start("", "f0")]);
        let multi = AttemptWorktree {
            forked_from: None,
            repos: vec![
                sambl_wire::AttemptRepo {
                    repo: "acme-booking".into(),
                    path: "C:/w/plan/acme-booking".into(),
                    forked_from: "f1".into(),
                },
                sambl_wire::AttemptRepo {
                    repo: "acme-web".into(),
                    path: "C:/w/plan/acme-web".into(),
                    forked_from: "f2".into(),
                },
            ],
            ..single.clone()
        };
        assert_eq!(
            checkout_start_commits(&multi),
            vec![start("acme-booking", "f1"), start("acme-web", "f2")]
        );
        assert_eq!(
            StartHeadsJob::of("attempt-1", &multi).repos,
            vec![
                (
                    "acme-booking".to_string(),
                    PathBuf::from("C:/w/plan/acme-booking")
                ),
                ("acme-web".to_string(), PathBuf::from("C:/w/plan/acme-web")),
            ]
        );
        assert_eq!(
            StartHeadsJob::of("attempt-1", &single).repos,
            vec![(String::new(), PathBuf::from("C:/w/plan"))]
        );
    }

    #[test]
    fn a_single_repo_check_gets_sambl_base_only() {
        let bases = [base("", "C:/w/plan", Some("abc"))];
        assert_eq!(
            names(&step_vars(&bases, "", Path::new("C:/w/plan"))),
            pairs(&[("SAMBL_BASE", "abc")])
        );
        // One repo of a multi-repo workspace: SAMBL_BASE too.
        let bases = [base("acme-booking", "C:/w/plan/acme-booking", Some("abc"))];
        assert_eq!(
            names(&step_vars(&bases, "", Path::new("C:/w/plan"))),
            pairs(&[("SAMBL_BASE_ACME_BOOKING", "abc"), ("SAMBL_BASE", "abc")])
        );
    }

    #[test]
    fn sambl_base_follows_the_repo_a_command_runs_in() {
        let bases = [
            base("acme-booking", "C:/w/plan/acme-booking", Some("b1")),
            base("acme-web", "C:/w/plan/acme-web", Some("a1")),
        ];
        let both = [
            ("SAMBL_BASE_ACME_BOOKING", "b1"),
            ("SAMBL_BASE_ACME_WEB", "a1"),
        ];
        // At the workspace root: per repo only.
        assert_eq!(
            names(&step_vars(&bases, "", Path::new("C:/w/plan"))),
            pairs(&both)
        );
        // A command of acme-web's entry, or one run in its folder.
        let mut in_acme_web = both.to_vec();
        in_acme_web.push(("SAMBL_BASE", "a1"));
        assert_eq!(
            names(&step_vars(&bases, "acme-web", Path::new("C:/w/plan"))),
            pairs(&in_acme_web)
        );
        assert_eq!(
            names(&step_vars(
                &bases,
                "",
                Path::new("C:\\W\\plan\\acme-web\\src")
            )),
            pairs(&in_acme_web)
        );
        // `acme-web-tools` is not inside `acme-web`.
        assert_eq!(
            names(&step_vars(
                &bases,
                "",
                Path::new("C:/w/plan/acme-web-tools")
            )),
            pairs(&both)
        );
    }

    #[test]
    fn an_unknown_base_leaves_its_variable_unset() {
        let bases = [
            base("acme-booking", "C:/w/plan/acme-booking", None),
            base("acme-web", "C:/w/plan/acme-web", Some("a1")),
        ];
        assert_eq!(
            names(&step_vars(&bases, "acme-booking", Path::new("C:/w/plan"))),
            pairs(&[("SAMBL_BASE_ACME_WEB", "a1")])
        );
        assert!(step_vars(&[base("", "C:/w/plan", None)], "", Path::new("C:/w/plan")).is_empty());
        assert!(step_vars(&[], "", Path::new("C:/w/plan")).is_empty());
    }

    #[test]
    fn resolving_a_base_git_cannot_find_leaves_it_unknown() {
        let dir = sambl_natives::scratch::TempGuard::unique("check-base-resolve");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&*dir)
                .args([
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "user.name=t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "base"]);
        let main = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "-b", "plan"]);
        std::fs::write(dir.join("b.txt"), "b\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "plan work"]);
        let refs = [
            BaseRef {
                repo: String::new(),
                dir: dir.to_path_buf(),
                rev: "refs/heads/main".into(),
            },
            BaseRef {
                repo: "gone".into(),
                dir: dir.to_path_buf(),
                rev: "refs/heads/no-such-branch".into(),
            },
            BaseRef {
                repo: "skipped".into(),
                dir: dir.to_path_buf(),
                rev: "refs/heads/main".into(),
            },
            BaseRef {
                repo: "unplanned".into(),
                dir: dir.to_path_buf(),
                rev: String::new(),
            },
        ];
        let (bases, notes) = resolve(&refs, |base| {
            (base.repo != "skipped").then(|| "HEAD".to_string())
        });
        assert_eq!(bases[0].commit.as_deref(), Some(main.as_str()));
        assert_eq!(bases[1].commit, None);
        assert_eq!(bases[2].commit, None);
        assert_eq!(bases[3].commit, None);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("no-such-branch"), "{notes:?}");
        let text = describe(&refs, &bases, &notes);
        assert!(
            text.contains(&format!(
                "# SAMBL_BASE={main} (merge-base of HEAD and main)"
            )),
            "{text}"
        );
        assert!(text.contains("# SAMBL_BASE_GONE is not set"), "{text}");
        assert!(
            text.contains("# SAMBL_BASE_UNPLANNED is not set: unplanned has no plan base branch"),
            "{text}"
        );
    }
}
