//! Merged residue (`AttemptWorktree::pending_removal`): a worker checkout
//! whose removal started but could not finish because something still held
//! its folder. The journal records it, sweeps (after a restart too) finish
//! the removal once the folder is released without needing the worker
//! branch, and no new attempt is handed the folder.

use super::*;

/// Keeps a checkout from being deleted the way a process working in it does
/// on Windows (os error 32): a file in its `held/` folder (ignored, so the
/// checkout stays clean) open without sharing; elsewhere `held/` is made
/// read-only so its entries can't go. Dropping it lets go.
struct Hold {
    dir: PathBuf,
    _file: Option<std::fs::File>,
}

impl Hold {
    fn new(repo: &Path, checkout: &Path) -> Hold {
        let exclude = repo.join(".git").join("info").join("exclude");
        let mut ignored = std::fs::read_to_string(&exclude).unwrap_or_default();
        if !ignored.lines().any(|line| line == "held/") {
            ignored.push_str("\nheld/\n");
            std::fs::write(&exclude, ignored).unwrap();
        }
        let dir = checkout.join("held");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("open.txt");
        std::fs::write(&file, "held\n").unwrap();
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            Some(
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&file)
                    .unwrap(),
            )
        };
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::PermissionsExt;
            let _ = file;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            None
        };
        Hold { dir, _file: file }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o755));
        }
        let _ = &self.dir;
    }
}

/// The `attempt-checkout-residue` events journaled so far.
fn residue_events(daemon: &Daemon) -> Vec<Event> {
    daemon
        .read_after(0, u64::MAX)
        .unwrap()
        .into_iter()
        .map(|event| event.event)
        .filter(|event| matches!(event, Event::AttemptCheckoutResidue { .. }))
        .collect()
}

fn pending(daemon: &Daemon, attempt_id: &str) -> bool {
    attempt_of(daemon, attempt_id)
        .worktree
        .is_some_and(|checkout| checkout.pending_removal)
}

fn reported(daemon: &Daemon, path: &Path) -> Option<WorktreeEntry> {
    items_of_kind(daemon, ATTENTION_STALE_WORKTREES)
        .into_iter()
        .flat_map(|item| item.worktrees)
        .find(|entry| disk::same_path(Path::new(&entry.path), path))
}

fn delete_branch(repo: &Path, branch: &str) {
    git_in(repo, &["update-ref", "-d", &format!("refs/heads/{branch}")]);
}

#[test]
fn a_deferred_removal_is_recorded_and_the_branch_kept_until_it_is() {
    let (_path, mut daemon, repo, run_id, attempt_id, agent, checkout) =
        journaled_plan_attempt("residue-record");
    let hold = Hold::new(&repo, &checkout);
    // Worker done merges, then sweeps: nothing is left to dispatch, so its
    // checkout goes, and the hold cuts that removal short.
    plan_worker_done(&mut daemon, &run_id, &attempt_id, &agent).unwrap();
    assert!(checkout.exists(), "held");
    let branch = attempt_of(&daemon, &attempt_id).worktree.unwrap().branch;
    assert!(
        !worktrees::is_registered(&repo, &checkout).unwrap(),
        "the removal started"
    );
    assert!(pending(&daemon, &attempt_id), "recorded as merged residue");
    let events = residue_events(&daemon);
    let Some(Event::AttemptCheckoutResidue {
        attempt_id: owner,
        path,
        repo: of,
        branch: recorded_branch,
        pending: true,
    }) = events.last()
    else {
        panic!("{events:?}");
    };
    assert_eq!(owner, &attempt_id);
    assert!(disk::same_path(Path::new(path), &checkout));
    assert!(disk::same_path(
        Path::new(of),
        &worktrees::toplevel(&repo).unwrap().0
    ));
    assert_eq!(recorded_branch, &branch);
    // The pass that recorded it kept the branch: until the record is in the
    // journal, the branch is the only proof the folder's work is merged.
    assert!(worktrees::branch_exists(&repo, &branch));
    assert!(
        reported(&daemon, &checkout).is_none(),
        "merged: not reported"
    );

    // Still held: retried, still pending, never reported.
    daemon.sweep_merged_worktrees();
    assert!(checkout.exists());
    assert!(pending(&daemon, &attempt_id));
    assert!(reported(&daemon, &checkout).is_none());

    drop(hold);
    daemon.sweep_merged_worktrees();
    assert!(!checkout.exists(), "released: removed");
    assert!(!pending(&daemon, &attempt_id), "record cleared");
    assert!(
        !worktrees::branch_exists(&repo, &branch),
        "a merged worker branch checked out nowhere is deleted"
    );
    let events = residue_events(&daemon);
    assert!(
        matches!(
            events.last(),
            Some(Event::AttemptCheckoutResidue { pending: false, .. })
        ),
        "{events:?}"
    );
    remove_plan_worktree(&repo, &daemon, &run_id);
    drop(daemon);
    let _ = std::fs::remove_dir_all(repo);
}

#[test]
fn recorded_residue_survives_a_restart_and_goes_once_released_even_without_its_branch() {
    let (path, mut daemon, repo, run_id, attempt_id, agent, checkout) =
        journaled_plan_attempt("residue-restart");
    let hold = Hold::new(&repo, &checkout);
    plan_worker_done(&mut daemon, &run_id, &attempt_id, &agent).unwrap();
    assert!(pending(&daemon, &attempt_id));
    let branch = attempt_of(&daemon, &attempt_id).worktree.unwrap().branch;

    // The daemon restarts; meanwhile the branch was pruned (the record is
    // the proof now) and the holder let go.
    drop(daemon);
    if worktrees::branch_exists(&repo, &branch) {
        delete_branch(&repo, &branch);
    }
    let mut daemon = Daemon::open(&path).unwrap();
    assert!(
        pending(&daemon, &attempt_id),
        "the record survives a restart"
    );
    // Still held after the restart: kept and retried, not reported.
    daemon.sweep_merged_worktrees();
    assert!(checkout.exists());
    assert!(reported(&daemon, &checkout).is_none());
    drop(hold);
    daemon.sweep_merged_worktrees();
    assert!(!checkout.exists(), "the startup sweep removes it");
    assert!(!pending(&daemon, &attempt_id));
    assert!(reported(&daemon, &checkout).is_none());
    remove_plan_worktree(&repo, &daemon, &run_id);
    drop(daemon);
    let _ = std::fs::remove_dir_all(repo);
}

#[test]
fn an_unregistered_folder_without_branch_or_record_is_kept_and_reported() {
    let (_path, mut daemon, repo, run_id, attempt_id, agent, checkout) =
        journaled_plan_attempt("residue-unrecorded");
    // A lock refuses the removal before it starts: nothing is recorded.
    git_in(&repo, &["worktree", "lock", checkout.to_str().unwrap()]);
    plan_worker_done(&mut daemon, &run_id, &attempt_id, &agent).unwrap();
    assert!(checkout.exists());
    assert!(!pending(&daemon, &attempt_id), "refused, not residue");
    assert!(residue_events(&daemon).is_empty());
    let branch = attempt_of(&daemon, &attempt_id).worktree.unwrap().branch;
    // What an older daemon left: an unregistered folder, its branch pruned,
    // no record. Nothing proves its work merged.
    git_in(&repo, &["worktree", "unlock", checkout.to_str().unwrap()]);
    std::fs::remove_file(checkout.join(".git")).unwrap();
    git_in(&repo, &["worktree", "prune"]);
    delete_branch(&repo, &branch);
    daemon.sweep_merged_worktrees();
    assert!(checkout.exists(), "never deleted");
    let entry = reported(&daemon, &checkout).expect("reported");
    assert_eq!(entry.reason, format!("unmerged commits on {branch}"));
    assert!(!pending(&daemon, &attempt_id));
    remove_plan_worktree(&repo, &daemon, &run_id);
    drop(daemon);
    let _ = std::fs::remove_dir_all(&checkout);
    let _ = std::fs::remove_dir_all(repo);
}

#[test]
fn an_unrecorded_residue_folder_keeps_its_branch_until_the_sweep_finishes_it() {
    let (_path, mut daemon, repo, run_id, attempt_id, agent, checkout) =
        journaled_plan_attempt("residue-keep-branch");
    git_in(&repo, &["worktree", "lock", checkout.to_str().unwrap()]);
    plan_worker_done(&mut daemon, &run_id, &attempt_id, &agent).unwrap();
    let branch = attempt_of(&daemon, &attempt_id).worktree.unwrap().branch;
    // Unregistered residue no record names, still held.
    git_in(&repo, &["worktree", "unlock", checkout.to_str().unwrap()]);
    std::fs::remove_file(checkout.join(".git")).unwrap();
    git_in(&repo, &["worktree", "prune"]);
    let hold = Hold::new(&repo, &checkout);
    daemon.sweep_merged_worktrees();
    assert!(checkout.exists());
    assert!(
        worktrees::branch_exists(&repo, &branch),
        "not pruned while it is the only proof"
    );
    assert!(
        pending(&daemon, &attempt_id),
        "the failed removal is recorded"
    );
    drop(hold);
    daemon.sweep_merged_worktrees();
    assert!(!checkout.exists());
    assert!(!pending(&daemon, &attempt_id));
    assert!(reported(&daemon, &checkout).is_none());
    remove_plan_worktree(&repo, &daemon, &run_id);
    drop(daemon);
    let _ = std::fs::remove_dir_all(repo);
}

#[test]
fn a_folder_pending_removal_is_never_recycled() {
    let mut daemon = Daemon::in_memory().unwrap();
    let (repo, _) = test_repo("residue-recycle");
    let run_id = plan_on(
        &mut daemon,
        &repo,
        "residue-recycle",
        WorktreePolicy::Isolated,
    );
    for (id, status) in [
        ("r1", StageStatus::Running),
        ("r2", StageStatus::Running),
        // Still to come: the plan keeps a checkout to recycle.
        ("r3", StageStatus::Queued),
    ] {
        append_test_stage(&mut daemon, &run_id, id, id, status, None);
    }
    let (r1, agent1, cwd1) = attempt_on(&mut daemon, &run_id, "r1", 1);
    std::fs::write(cwd1.join("r1.txt"), "r1\n").unwrap();
    commit_all(&cwd1, "r1");
    plan_worker_done(&mut daemon, &run_id, &r1, &agent1).unwrap();
    assert!(cwd1.exists(), "kept for the next stage");
    // Its removal was cut short since (merged residue).
    let owner = attempt_of(&daemon, &r1);
    daemon
        .journal
        .append(&disk::residue_event(&owner, &cwd1, &repo, true))
        .unwrap();

    let (r2, _, cwd2) = attempt_on(&mut daemon, &run_id, "r2", 1);
    assert!(
        !disk::same_path(&cwd2, &cwd1),
        "a new worker gets a fresh checkout"
    );
    let checkout = attempt_of(&daemon, &r2).worktree.unwrap();
    assert!(!checkout.recycled);
    assert!(!checkout.pending_removal);
    assert!(cwd2.exists());

    let folders: Vec<PathBuf> = [cwd1, cwd2, daemon.plan_worktree_path(&run_id)].into();
    drop(daemon);
    for folder in folders.iter().chain([&repo]) {
        let _ = std::fs::remove_dir_all(folder);
    }
}
