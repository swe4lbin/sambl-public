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

use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
    Some(format!("SAMBL_BASE_{tail}"))
}

/// Whether `name` is one of these variables (`SAMBL_BASE`,
/// `SAMBL_BASE_*`), in any case: Windows names ignore it.
pub(crate) fn is_base_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper == "SAMBL_BASE" || upper.starts_with("SAMBL_BASE_")
}

/// Base variables in this process's environment: removed from every check
/// command, so a nested daemon's checks never see an outer check's bases.
pub(crate) fn inherited() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| name.to_str().is_some_and(is_base_var))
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
    let mut vars: Vec<BaseVar> = Vec::new();
    for base in bases {
        let (Some(name), Some(commit)) = (var_name(&base.repo), &base.commit) else {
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
            name: "SAMBL_BASE".into(),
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
