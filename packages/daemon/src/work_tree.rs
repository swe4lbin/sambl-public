//! A checkout's work tree as Git would commit it, without touching it:
//! the tree a check reads (reuse by tree, `check_reuse`, `verify_reuse`) and,
//! in the private build, the snapshot the check host's code sync pushes.

use std::path::{Path, PathBuf};

use crate::worktrees::git_command;

fn sha256_hex(text: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A short hash of `text`, for names.
pub(crate) fn short_hash(text: &str) -> u64 {
    u64::from_str_radix(&sha256_hex(text)[..16], 16).unwrap_or(0)
}

pub(crate) fn git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut command = git_command();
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

/// The work tree of `dir` as Git would commit it: modified, deleted,
/// renamed and untracked files that Git does not ignore (`.gitattributes`,
/// `core.autocrlf` applied), with its HEAD commit and HEAD's tree. Touches no
/// file, the real index, HEAD, a branch or the reflog: it works in a
/// temporary index `scratch/<tag>-<hash of dir>.index`. The tree a check
/// reads, here and (synced as `snapshot_commit`) on a check host alike.
pub(crate) fn work_tree(dir: &Path, tag: &str, scratch: &Path) -> Result<WorkTree, String> {
    let head = git(dir, None, &["rev-parse", "HEAD"])?;
    std::fs::create_dir_all(scratch)
        .map_err(|error| format!("create {}: {error}", scratch.display()))?;
    let index = scratch.join(format!(
        "{tag}-{:08x}.index",
        short_hash(&dir.to_string_lossy()) as u32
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
    let copied = real.is_some_and(|real| copy_index(&real, &index));
    let result = (|| {
        if !copied {
            git(dir, Some(&index), &["read-tree", "HEAD"])?;
        }
        git(dir, Some(&index), &["add", "-A", "--", "."])?;
        let tree = git(dir, Some(&index), &["write-tree"])?;
        let head_tree = git(dir, None, &["rev-parse", "HEAD^{tree}"])?;
        Ok(WorkTree {
            head: head.clone(),
            head_tree,
            tree,
        })
    })();
    let _ = std::fs::remove_file(&index);
    result
}

/// Copy the real index to `copy` with the real one's mtime. Git hashes an
/// entry again when its file is not older than the index (racily clean);
/// a copy with a new mtime made a same-size rewrite in the index's second
/// look unchanged, so a check read the old file.
fn copy_index(real: &Path, copy: &Path) -> bool {
    std::fs::copy(real, copy).is_ok()
        && std::fs::metadata(real)
            .and_then(|meta| meta.modified())
            .and_then(|at| {
                std::fs::File::options()
                    .write(true)
                    .open(copy)?
                    .set_modified(at)
            })
            .is_ok()
}

/// What `work_tree` found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkTree {
    pub head: String,
    pub head_tree: String,
    /// The work tree's own: `head_tree` when nothing changed.
    pub tree: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_natives::scratch::TempGuard;
    use std::time::Duration;

    fn run(dir: &Path, args: &[&str]) {
        let out = git_command()
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn a_same_size_rewrite_in_the_index_second_is_in_the_work_tree() {
        let dir = TempGuard::unique("sync-racy");
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        run(&repo, &["config", "user.email", "t@t"]);
        run(&repo, &["config", "user.name", "t"]);
        // Only mtime and size decide, as for a rewrite in place.
        run(&repo, &["config", "core.trustctime", "false"]);
        let file = repo.join("lock.json");
        std::fs::write(&file, "{\"v\": 1}\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-q", "-m", "v1"]);
        let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();
        // Rewritten with the same size in the second the index was written:
        // its stat data match the index entry, and the index is no older.
        std::fs::write(&file, "{\"v\": 2}\n").unwrap();
        let touch = |path: &Path| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(stamp)
                .unwrap()
        };
        touch(&file);
        touch(&repo.join(".git").join("index"));
        // Later than the index: a copy with a new mtime lost the racy check.
        std::thread::sleep(Duration::from_millis(1100));

        let found = work_tree(&repo, "check-1", &dir.join("scratch")).unwrap();
        assert_ne!(found.tree, found.head_tree, "the rewrite was missed");
        let blob = git(
            &repo,
            None,
            &["rev-parse", &format!("{}:lock.json", found.tree)],
        )
        .unwrap();
        let want = git(&repo, None, &["hash-object", "lock.json"]).unwrap();
        assert_eq!(blob, want);
    }
}
