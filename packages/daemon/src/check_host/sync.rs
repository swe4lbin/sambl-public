//! Code sync (ADR-007 section 2): the local work tree as a commit, without
//! touching it; pushed into the host's bare mirror of the repo; checked out
//! in the remote checkout of the local one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::worktrees::{self, quiet_command};

use super::ssh::{self, HostKeys};
use super::HostTarget;

/// One repo of a check as it is on the host.
#[derive(Clone, Debug)]
pub(crate) struct SyncedRepo {
    /// Relative to the check's root ("" = the root itself).
    pub rel: String,
    /// Its mirror's name on the host.
    pub slug: String,
    /// The commit the remote checkout is at.
    pub commit: String,
    /// The lockfiles of that commit (`worktrees::lockfile_key`).
    pub lockfile_key: Option<String>,
    /// The last setup that passed there: `<lockfile key>\t<check>\t<command>`.
    pub setup_state: Option<String>,
}

/// The mirror name of `rel`: `_root` for the root, else its path with `/`
/// as `--` and anything unusual as `_`.
pub(crate) fn repo_slug(rel: &str) -> String {
    if rel.is_empty() {
        return "_root".into();
    }
    rel.replace('\\', "/")
        .trim_matches('/')
        .replace('/', "--")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut command = quiet_command("git");
    command.arg("-C").arg(dir).args(args);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    if args.first() == Some(&"commit-tree") {
        // A checkout with no Git identity configured still snapshots.
        for (key, value) in [
            ("GIT_AUTHOR_NAME", "sambl"),
            ("GIT_AUTHOR_EMAIL", "sambl@localhost"),
            ("GIT_COMMITTER_NAME", "sambl"),
            ("GIT_COMMITTER_EMAIL", "sambl@localhost"),
        ] {
            command.env(key, value);
        }
    }
    let out = command
        .output()
        .map_err(|error| format!("spawn git: {error}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The work tree of `dir` as a commit on top of its HEAD: modified,
/// deleted, renamed and untracked files that Git does not ignore, as Git
/// would commit them (`.gitattributes`, `core.autocrlf`). HEAD itself when
/// nothing changed. Touches no file, the real index, HEAD, a branch or the
/// reflog: it works in a temporary index under `scratch`, and only keeps
/// `refs/sambl/check-snapshots/<check>` (for the push) until `release`.
pub(crate) fn snapshot_commit(
    dir: &Path,
    check_id: &str,
    scratch: &Path,
) -> Result<String, String> {
    let head = git(dir, None, &["rev-parse", "HEAD"])?;
    std::fs::create_dir_all(scratch)
        .map_err(|error| format!("create {}: {error}", scratch.display()))?;
    let index = scratch.join(format!(
        "{check_id}-{:08x}.index",
        super::short_hash(&dir.to_string_lossy()) as u32
    ));
    let _ = std::fs::remove_file(&index);
    // Start from a copy of the real index: its stat data spare hashing
    // every file again. Else from HEAD.
    let real = git(
        dir,
        None,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )
    .map(PathBuf::from)
    .ok()
    .filter(|path| path.is_file());
    let copied = real.is_some_and(|real| std::fs::copy(real, &index).is_ok());
    let result = (|| {
        if !copied {
            git(dir, Some(&index), &["read-tree", "HEAD"])?;
        }
        git(dir, Some(&index), &["add", "-A", "--", "."])?;
        let tree = git(dir, Some(&index), &["write-tree"])?;
        let head_tree = git(dir, None, &["rev-parse", "HEAD^{tree}"])?;
        if tree == head_tree {
            return Ok(head.clone());
        }
        let message = format!("sambl {check_id}: work tree of {}", dir.display());
        let commit = git(
            dir,
            None,
            &["commit-tree", &tree, "-p", &head, "-m", &message],
        )?;
        git(
            dir,
            None,
            &[
                "update-ref",
                &format!("refs/sambl/check-snapshots/{check_id}"),
                &commit,
            ],
        )?;
        Ok(commit)
    })();
    let _ = std::fs::remove_file(&index);
    result
}

/// Drop the ref `snapshot_commit` kept.
pub(crate) fn release(dir: &Path, check_id: &str) {
    let _ = git(
        dir,
        None,
        &[
            "update-ref",
            "-d",
            &format!("refs/sambl/check-snapshots/{check_id}"),
        ],
    );
}

/// The remote path of the bare mirror `slug`.
fn mirror_path(target: &HostTarget, slug: &str) -> String {
    format!("{}/{}/mirrors/{slug}.git", target.base_dir, target.ws)
}

/// Sync `repos` (rel, local dir) of check `check_id` into remote checkout
/// `key`: snapshot, mirror, push, check out. The host notes `local`, the
/// local checkout, so upkeep removes the remote one once it is gone
/// (`trim`). Blocking, a few seconds.
pub(crate) fn sync(
    target: &HostTarget,
    check_id: &str,
    key: &str,
    local: Option<&Path>,
    repos: &[(String, PathBuf)],
) -> Result<Vec<SyncedRepo>, String> {
    let ssh = target.ssh()?;
    let mut synced = Vec::new();
    for (rel, dir) in repos {
        let commit = snapshot_commit(dir, check_id, &target.scratch)
            .map_err(|error| format!("snapshot of {}: {error}", label(rel)))?;
        synced.push(SyncedRepo {
            rel: rel.clone(),
            slug: repo_slug(rel),
            lockfile_key: worktrees::lockfile_key(dir, &commit),
            commit,
            setup_state: None,
        });
    }
    let lines: Vec<String> = synced
        .iter()
        .map(|repo| {
            let rel = if repo.rel.is_empty() {
                ".".to_string()
            } else {
                repo.rel.replace('\\', "/")
            };
            format!("{} {} {rel}", repo.slug, repo.commit)
        })
        .collect();
    let local = local
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut fields: Vec<(&str, &str)> = vec![
        ("ws", &target.ws),
        ("key", key),
        ("check", check_id),
        ("instance", &target.instance),
        ("local", &local),
    ];
    fields.extend(lines.iter().map(|line| ("repo", line.as_str())));
    let input = ssh::header(&fields);
    let prepared = ssh::call(
        ssh.command(
            HostKeys::Pinned,
            &ssh.known_hosts,
            &target.runner("prepare"),
        ),
        &input,
        Duration::from_secs(60),
    )?;
    if !prepared.ok() {
        return Err(format!(
            "preparing the mirrors failed: {}",
            prepared.ssh_error()
        ));
    }
    let result = (|| {
        for ((rel, dir), repo) in repos.iter().zip(&synced) {
            let url = format!(
                "ssh://{}:{}{}",
                target.destination,
                target.port,
                mirror_path(target, &repo.slug)
            );
            let refspec = format!(
                "{}:refs/sambl/checks/{}/{check_id}",
                repo.commit, target.instance
            );
            let out = quiet_command("git")
                .arg("-C")
                .arg(dir)
                .args(["push", "--quiet", "--force", "--no-verify", &url, &refspec])
                .env("GIT_SSH_COMMAND", ssh.git_ssh_command())
                .env("GIT_SSH_VARIANT", "ssh")
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .map_err(|error| format!("spawn git push: {error}"))?;
            if !out.status.success() {
                return Err(format!(
                    "pushing {} failed: {}",
                    label(rel),
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
        Ok(())
    })();
    for (_, dir) in repos {
        release(dir, check_id);
    }
    result?;
    let checked_out = ssh::call(
        ssh.command(
            HostKeys::Pinned,
            &ssh.known_hosts,
            &target.runner("checkout"),
        ),
        &input,
        Duration::from_secs(600),
    )?;
    if !checked_out.ok() {
        return Err(format!(
            "the remote checkout failed: {}",
            checked_out.ssh_error()
        ));
    }
    for line in checked_out.text().lines() {
        let Some(rest) = line.strip_prefix("setup ") else {
            continue;
        };
        let (slug, state) = rest.split_once(' ').unwrap_or((rest, ""));
        if let Some(repo) = synced.iter_mut().find(|repo| repo.slug == slug) {
            repo.setup_state = Some(state.trim().to_string()).filter(|state| !state.is_empty());
        }
    }
    Ok(synced)
}

fn label(rel: &str) -> &str {
    if rel.is_empty() {
        "the repo"
    } else {
        rel
    }
}
