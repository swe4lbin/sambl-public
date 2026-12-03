//! What a check's commands leave behind in the checkout they run in.
//!
//! Check commands get an output folder outside the checkout (`VERIFY_OUT`),
//! but a script or test may still write into it: in plan run-92756 the e2e
//! scripts rewrote 45 committed screenshots in the plan checkout and Land
//! refused it as having uncommitted changes. So before the commands run the
//! check records each work tree's dirty paths (with a fingerprint of their
//! content), and afterwards compares:
//! - a final verification's plan checkout ([`Guard::Restore`]) is clean but
//!   for the merge commit the Verify step made, which is HEAD by then: files
//!   the commands changed go back to HEAD and files they created go;
//! - a worker's checkout ([`Guard::Report`]) may hold the worker's own
//!   edits: nothing is touched, the changed paths are only named.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::worktrees;

/// What becomes of files a check's commands changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Guard {
    /// Restore them: the plan checkout of a final verification.
    Restore,
    /// Only name them: a worker's checkout.
    Report,
}

/// Files up to this size are fingerprinted by content; bigger ones by size
/// and modification time.
const HASH_MAX: u64 = 16 * 1024 * 1024;

/// Paths a note names before "and N more".
const NAMED_MAX: usize = 10;

/// What a dirty path held.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Content {
    Missing,
    Dir,
    File { len: u64, print: u64 },
}

fn content_of(path: &Path) -> Content {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Content::Missing;
    };
    if meta.is_dir() {
        return Content::Dir;
    }
    let len = meta.len();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let bytes = (len <= HASH_MAX)
        .then(|| std::fs::read(path).ok())
        .flatten();
    match bytes {
        Some(bytes) => bytes.hash(&mut hasher),
        None => meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .hash(&mut hasher),
    }
    Content::File {
        len,
        print: hasher.finish(),
    }
}

/// One work tree's uncommitted paths when the check started.
pub(crate) struct Before {
    top: PathBuf,
    /// The work tree's folder name, put before its paths when a check runs
    /// in several.
    label: String,
    dirty: HashMap<String, (String, Content)>,
}

/// The work trees the check commands run in (`dirs`), as they are now. A
/// folder outside Git, or one whose status can't be read, is left out.
pub(crate) fn snapshot(dirs: &[PathBuf]) -> Vec<Before> {
    let mut tops: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let Some((top, _)) = worktrees::toplevel(dir) else {
            continue;
        };
        if !tops.contains(&top) {
            tops.push(top);
        }
    }
    tops.into_iter()
        .filter_map(|top| {
            let entries = match worktrees::dirty_entries(&top) {
                Ok(entries) => entries,
                Err(error) => {
                    tracing::warn!(path = %top.display(), %error, "check: could not read the checkout's status");
                    return None;
                }
            };
            let dirty = entries
                .into_iter()
                .map(|(xy, path)| {
                    let content = content_of(&top.join(&path));
                    (path, (xy, content))
                })
                .collect();
            let label = top
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            Some(Before { top, label, dirty })
        })
        .collect()
}

/// Paths the commands changed in one work tree.
#[derive(Debug, Default)]
struct Changed {
    /// Tracked files that were clean (modified, deleted, staged).
    tracked: Vec<String>,
    /// Untracked files that were not there.
    created: Vec<String>,
    /// Paths that were already uncommitted and now differ (or became clean).
    dirty: Vec<String>,
}

fn changed(before: &Before) -> Result<Changed, String> {
    let mut out = Changed::default();
    let mut seen = HashSet::new();
    for (xy, path) in worktrees::dirty_entries(&before.top)? {
        if !seen.insert(path.clone()) {
            continue;
        }
        match before.dirty.get(&path) {
            Some((was_xy, was)) => {
                if *was_xy != xy || *was != content_of(&before.top.join(&path)) {
                    out.dirty.push(path);
                }
            }
            None if xy == "??" => out.created.push(path),
            None => out.tracked.push(path),
        }
    }
    for path in before.dirty.keys() {
        if !seen.contains(path) {
            out.dirty.push(path.clone());
        }
    }
    out.dirty.sort();
    Ok(out)
}

/// Remove `path` (a file the commands created), then each parent folder up
/// to `top` that is empty now.
fn remove_created(top: &Path, rel: &str) -> std::io::Result<()> {
    let path = top.join(rel);
    std::fs::remove_file(&path)?;
    let mut dir = path.parent();
    while let Some(parent) = dir {
        if parent == top || !parent.starts_with(top) || std::fs::remove_dir(parent).is_err() {
            break;
        }
        dir = parent.parent();
    }
    Ok(())
}

/// `a, b, c and 4 more`.
fn named(paths: &[String]) -> String {
    let mut text = paths
        .iter()
        .take(NAMED_MAX)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if paths.len() > NAMED_MAX {
        text.push_str(&format!(" and {} more", paths.len() - NAMED_MAX));
    }
    text
}

fn files(count: usize) -> String {
    if count == 1 {
        "1 file".into()
    } else {
        format!("{count} files")
    }
}

/// Compare the work trees with `before` and act as `guard` says. `None`
/// when the commands changed nothing; else what was found and done, for
/// the check's result.
pub(crate) fn settle(before: &[Before], guard: Guard) -> Option<String> {
    let several = before.len() > 1;
    let mut restored = Vec::new();
    let mut left = Vec::new();
    let mut dirty = Vec::new();
    let mut failures = Vec::new();
    for tree in before {
        let label = |path: &String| {
            if several {
                format!("{}/{path}", tree.label)
            } else {
                path.clone()
            }
        };
        let changed = match changed(tree) {
            Ok(changed) => changed,
            Err(error) => {
                failures.push(format!("could not read {}: {error}", tree.top.display()));
                continue;
            }
        };
        dirty.extend(changed.dirty.iter().map(label));
        match guard {
            Guard::Report => {
                left.extend(changed.tracked.iter().map(label));
                left.extend(
                    changed
                        .created
                        .iter()
                        .map(|path| format!("{} (new)", label(path))),
                );
            }
            Guard::Restore => {
                match worktrees::restore_from_head(&tree.top, &changed.tracked) {
                    Ok(()) => restored.extend(changed.tracked.iter().map(label)),
                    Err(error) => {
                        failures.push(error);
                        left.extend(changed.tracked.iter().map(label));
                    }
                }
                for path in &changed.created {
                    match remove_created(&tree.top, path) {
                        Ok(()) => restored.push(format!("{} (new, removed)", label(path))),
                        Err(error) => {
                            failures.push(format!("remove {path}: {error}"));
                            left.push(format!("{} (new)", label(path)));
                        }
                    }
                }
            }
        }
    }
    let mut parts = Vec::new();
    if !restored.is_empty() {
        parts.push(format!(
            "restored {} the check commands changed: {}",
            files(restored.len()),
            named(&restored)
        ));
    }
    if !left.is_empty() {
        let what = match guard {
            Guard::Report => "left as they are; commit, keep or discard them yourself",
            Guard::Restore => "could not be restored",
        };
        parts.push(format!(
            "the check commands changed {} in the checkout ({what}): {}",
            files(left.len()),
            named(&left)
        ));
    }
    if !dirty.is_empty() {
        parts.push(format!(
            "the check commands changed {} that were already uncommitted (left as they are): {}",
            files(dirty.len()),
            named(&dirty)
        ));
    }
    parts.extend(failures);
    (!parts.is_empty()).then(|| parts.join("; "))
}
