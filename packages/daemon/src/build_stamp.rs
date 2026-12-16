//! Which Git files `build.rs` watches so the commit it stamps into
//! `SAMBL_COMMIT` follows HEAD. Shared with the daemon's tests (std only).
//!
//! A branch whose ref is packed has no loose ref file, and Cargo reruns a
//! build script on every build while a watched file is missing. A land
//! then writes the loose ref, which nothing watched: a release build of
//! 942272fa printed commit=fe4e0967e637. The branch's reflog is appended at
//! every move of the branch, packed or not, so it is watched instead.

use std::path::{Path, PathBuf};

/// The files (or, failing them, the folder) to watch for a checkout whose
/// own Git folder is `git_dir`, shared one `common_dir`, on `branch` (the
/// full ref, `refs/heads/<name>`; `None` when HEAD is detached).
pub fn watched_paths(git_dir: &Path, common_dir: &Path, branch: Option<&str>) -> Vec<PathBuf> {
    // HEAD names the branch, or the commit itself when detached.
    let mut paths = vec![git_dir.join("HEAD")];
    let packed = common_dir.join("packed-refs");
    if packed.exists() {
        paths.push(packed);
    }
    let Some(branch) = branch else {
        return paths;
    };
    let loose = common_dir.join(branch);
    let reflog = common_dir.join("logs").join(branch);
    let mut found = false;
    for path in [loose.clone(), reflog] {
        if path.exists() {
            paths.push(path);
            found = true;
        }
    }
    // Neither: the nearest folder above the loose ref, whose scan sees it
    // written (more reruns, as every branch below it moves, but never a
    // stale stamp).
    if !found {
        if let Some(dir) = loose
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(common_dir))
            .find(|dir| dir.is_dir())
        {
            paths.push(dir.to_path_buf());
        }
    }
    paths
}
