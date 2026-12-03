//! Disk sizing off the lock ([`Sizing::run`]): unchanged folders are not
//! walked again, changed, new and trimmed ones are; and a benchmark of one
//! pass over real folders.

use super::*;
use sambl_natives::scratch::TempGuard;

/// The walk before 2026-11-24: one `symlink_metadata` per entry.
fn old_tree_size(path: &Path, files: &mut u64) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if sambl_natives::scratch::is_link(&meta) {
        return 0;
    }
    if !meta.is_dir() {
        *files += 1;
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| old_tree_size(&entry.path(), files))
                .sum()
        })
        .unwrap_or(0)
}

/// Benchmark on real folders (read only): `SAMBL_SIZING_BENCH_ROOT` = a
/// worktree base, `SAMBL_SIZING_BENCH_INSTANCE` = the journal id. Prints
/// per folder the files read and the time of the old measure (each cache
/// walked, then the whole folder again, a `symlink_metadata` per entry), of
/// [`measure_folder`], and of the stamp that spares an unchanged folder.
/// The old walk runs first and warms the file system cache for the new: run
/// it twice (`SAMBL_SIZING_BENCH_ONLY` picks folders) to compare warm walks.
#[test]
#[ignore = "benchmark on real folders"]
fn sizing_bench() {
    let (Some(root), Some(instance)) = (
        std::env::var_os("SAMBL_SIZING_BENCH_ROOT"),
        std::env::var("SAMBL_SIZING_BENCH_INSTANCE").ok(),
    ) else {
        eprintln!("set SAMBL_SIZING_BENCH_ROOT and SAMBL_SIZING_BENCH_INSTANCE");
        return;
    };
    let folders = worktree_folders_in(&[PathBuf::from(root)], &instance);
    let mut all_files = 0;
    let mut all_entries = 0;
    let (mut old_total, mut new_total, mut stamp_total) =
        (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    // `SAMBL_SIZING_BENCH_SKIP`: go on after the first N folders.
    let skip = std::env::var("SAMBL_SIZING_BENCH_SKIP")
        .ok()
        .and_then(|skip| skip.parse().ok())
        .unwrap_or(0);
    // `SAMBL_SIZING_BENCH_ONLY`: folders whose path holds this.
    let only = std::env::var("SAMBL_SIZING_BENCH_ONLY").unwrap_or_default();
    let folders: Vec<&PathBuf> = folders
        .iter()
        .skip(skip)
        .filter(|folder| folder.to_string_lossy().contains(&only))
        .collect();
    for folder in &folders {
        let mut files = 0;
        let started = Instant::now();
        let caches: u64 = worktrees::build_caches(folder)
            .iter()
            .map(|cache| old_tree_size(cache, &mut files))
            .sum();
        let whole = old_tree_size(folder, &mut files);
        let old = started.elapsed();
        let entries_before = worktrees::entries_walked();
        let started = Instant::now();
        let size = measure_folder(folder);
        let new = started.elapsed();
        let entries = worktrees::entries_walked() - entries_before;
        let started = Instant::now();
        let same = Stamp::of(folder, &size.cache_dirs) == size.stamp;
        let stamp = started.elapsed();
        all_files += files;
        all_entries += entries;
        old_total += old;
        new_total += new;
        stamp_total += stamp;
        eprintln!(
            "{}: old {whole} B ({caches} B caches) {files} files read {} ms | new {} B ({} B) {entries} entries {} ms | stamp {} us same={same}",
            folder.display(),
            old.as_millis(),
            size.bytes,
            size.caches,
            new.as_millis(),
            stamp.as_micros()
        );
    }
    eprintln!(
        "{} folders: old {all_files} files read, {} ms; new {all_entries} entries, {} ms; stamps {} ms",
        folders.len(),
        old_total.as_millis(),
        new_total.as_millis(),
        stamp_total.as_millis()
    );
}

/// A folder with a file of `bytes`, in a temp folder (whose marker it
/// leaves out).
fn folder_with(name: &str, bytes: usize) -> (TempGuard, PathBuf) {
    let guard = TempGuard::new(name);
    let folder = guard.path().join("checkout");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("file"), vec![0u8; bytes]).unwrap();
    (guard, folder)
}

fn pass(folders: Vec<(PathBuf, Option<FolderSize>)>) -> Sized {
    sizing(folders).run()
}

fn sizing(folders: Vec<(PathBuf, Option<FolderSize>)>) -> Sizing {
    Sizing {
        folders,
        estimates: Vec::new(),
        dependency_sizes: HashMap::new(),
        awake: AwakeClock::system(),
    }
}

fn walked(sized: &Sized, folder: &Path) -> Option<FolderSize> {
    sized
        .folders
        .iter()
        .find(|(path, _)| path == folder)
        .and_then(|(_, size)| size.clone())
}

/// A pass over a folder measured lately that did not change does not walk
/// it; a changed or new folder is walked.
#[test]
fn unchanged_folders_are_not_walked_again_changed_and_new_ones_are() {
    let (_same_guard, same) = folder_with("sizing-same", 1000);
    let (_changed_guard, changed) = folder_with("sizing-changed", 2000);
    let first = pass(vec![(same.clone(), None), (changed.clone(), None)]);
    assert_eq!(first.walked, 2, "new folders are measured");
    let same_size = walked(&first, &same).expect("measured");
    let changed_size = walked(&first, &changed).expect("measured");
    assert_eq!(same_size.bytes, 1000);
    assert_eq!(changed_size.bytes, 2000);

    // A new top-level entry (a `target`, a `node_modules`) changes the stamp.
    std::fs::create_dir_all(changed.join("node_modules").join("x")).unwrap();
    std::fs::write(
        changed.join("node_modules").join("x").join("index.js"),
        vec![0u8; 500],
    )
    .unwrap();
    let before = worktrees::entries_walked();
    let second = pass(vec![
        (same.clone(), Some(same_size.clone())),
        (changed.clone(), Some(changed_size)),
    ]);
    assert_eq!(second.walked, 1, "only the changed folder");
    assert!(walked(&second, &same).is_none(), "unchanged: not walked");
    assert_eq!(walked(&second, &changed).expect("walked").bytes, 2500);
    // Only the changed folder's four entries were read.
    assert_eq!(worktrees::entries_walked() - before, 4);

    // Older than the freshness window, an unchanged folder is walked again.
    // Aged by a later `now`, not an earlier `measured`: an `Instant` an hour
    // back does not exist on a Windows PC (or CI runner) booted within it.
    let measured = same_size.measured;
    let within = sizing(vec![(same.clone(), Some(same_size.clone()))])
        .run_at(measured + FOLDER_FRESH - Duration::from_secs(1));
    assert_eq!(within.walked, 0, "still fresh: not walked");
    let third = sizing(vec![(same.clone(), Some(same_size))])
        .run_at(measured + FOLDER_FRESH + Duration::from_secs(1));
    assert_eq!(third.walked, 1);
    assert_eq!(walked(&third, &same).expect("walked").bytes, 1000);
}

/// A folder that is gone is forgotten, not measured as empty.
#[test]
fn a_gone_folder_is_forgotten() {
    let guard = TempGuard::new("sizing-gone");
    let gone = guard.path().join("nothing");
    let sized = pass(vec![(gone.clone(), None)]);
    assert_eq!(sized.gone, vec![gone]);
    assert_eq!(sized.walked, 0);
}

/// Build caches are read once: the size counts them once, their part is
/// told apart, and removing one (a trim) changes the stamp.
#[test]
fn caches_are_walked_once_and_a_trim_changes_the_stamp() {
    let guard = TempGuard::new("sizing-caches");
    let repo = guard.path().join("checkout");
    std::fs::create_dir_all(&repo).unwrap();
    let init = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(init.success());
    std::fs::write(repo.join(".git").join("info").join("exclude"), ".angular\n").unwrap();
    let cache = repo.join(".angular").join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("blob"), vec![0u8; 5000]).unwrap();
    let rest = worktrees::tree_size_link_safe(&repo) - 5000;
    let size = measure_folder(&repo);
    assert_eq!(size.caches, 5000);
    assert_eq!(size.bytes, rest + 5000);
    assert_eq!(size.cache_dirs, vec![repo.join(".angular")]);
    assert_eq!(Stamp::of(&repo, &size.cache_dirs), size.stamp);

    // A build adds files two levels down in its cache.
    std::fs::write(cache.join("more"), vec![0u8; 10]).unwrap();
    assert_ne!(Stamp::of(&repo, &size.cache_dirs), size.stamp);
    let size = measure_folder(&repo);

    std::fs::remove_dir_all(repo.join(".angular")).unwrap();
    assert_ne!(Stamp::of(&repo, &size.cache_dirs), size.stamp);
}

/// Serving daemon: the free-space check every minute measures folders
/// listed by a low-disk item once, then only looks at them; a sweep that
/// trimmed one forgets its size, so the next pass measures it again.
#[test]
fn listed_folders_are_measured_once_and_again_after_a_trim() {
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.serving = true;
    let (_a_guard, a) = folder_with("sizing-listed-a", 100);
    let (_b_guard, b) = folder_with("sizing-listed-b", 200);
    // Listed by a low-disk item: unknown sizes are wanted.
    assert_eq!(daemon.folder_size(&a), None);
    assert_eq!(daemon.folder_size(&b), None);
    let sizing = daemon.take_sizing().expect("the check is due");
    assert_eq!(sizing.folders.len(), 2);
    let sized = sizing.run();
    assert_eq!(sized.walked, 2);
    daemon.apply_sizing(sized).unwrap();
    assert_eq!(daemon.folder_size(&a), Some((100, 0)));
    assert_eq!(daemon.folder_size(&b), Some((200, 0)));

    // Next minute, no low-disk item: nothing to measure.
    daemon.last_disk_check = None;
    let sizing = daemon.take_sizing().expect("the check is due");
    assert!(sizing.folders.is_empty());
    daemon.apply_sizing(sizing.run()).unwrap();

    // A trim forgets the folder's size: wanted again once listed.
    daemon.apply_sweep(SweepOutcome {
        events: Vec::new(),
        report: Vec::new(),
        scratch_sizes: HashMap::new(),
        trimmed: vec![a.clone()],
    });
    assert_eq!(daemon.folder_size(&a), None);
    assert_eq!(daemon.folder_size(&b), Some((200, 0)));
    daemon.last_disk_check = None;
    let sizing = daemon.take_sizing().expect("the check is due");
    let folders: Vec<&PathBuf> = sizing.folders.iter().map(|(path, _)| path).collect();
    assert_eq!(folders, vec![&a]);
}

/// A long pass rests sizing so it keeps to its share of a core: the next
/// due check measures nothing until the rest is over.
#[test]
fn a_long_pass_rests_sizing() {
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.serving = true;
    let (_guard, a) = folder_with("sizing-rest", 100);
    daemon.note_sizing_pass(3, 1_000_000, Duration::from_secs(20));
    assert!(daemon.sizes.rest_until.is_some());
    assert_eq!(daemon.sizes.slow_passes, 0, "logged");
    assert_eq!(daemon.folder_size(&a), None);
    let sizing = daemon.take_sizing().expect("the check is due");
    assert!(sizing.folders.is_empty(), "resting");
    daemon.apply_sizing(sizing.run()).unwrap();
    assert!(
        daemon.sizes.rest_until.is_some(),
        "an empty pass keeps the rest"
    );
    // A second slow pass within the hour is counted, not logged.
    daemon.note_sizing_pass(3, 1_000_000, Duration::from_secs(20));
    assert_eq!(daemon.sizes.slow_passes, 1);
    daemon.sizes.rest_until = None;
    daemon.last_disk_check = None;
    let sizing = daemon.take_sizing().expect("the check is due");
    assert_eq!(sizing.folders.len(), 1, "wanted again after the rest");
}

/// A pass the PC slept through counts only its awake time: it does not
/// rest sizing for nine times the sleep (a 3 h sleep rested it 27 h). A
/// pass long in awake time still rests it.
#[test]
fn a_pass_the_pc_slept_through_does_not_rest_sizing() {
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.serving = true;
    let (_guard, a) = folder_with("sizing-slept", 100);
    let awake = Arc::new(std::sync::atomic::AtomicU64::new(1_000));
    let clock = {
        let awake = Arc::clone(&awake);
        AwakeClock::fake(move || awake.load(std::sync::atomic::Ordering::SeqCst))
    };
    // Hours asleep during the walk: awake time stands still.
    let sized = Sizing {
        awake: clock.clone(),
        ..sizing(vec![(a.clone(), None)])
    }
    .run();
    assert_eq!(sized.took, Duration::ZERO);
    daemon.apply_sizing(sized).unwrap();
    assert!(daemon.sizes.rest_until.is_none(), "rested after a sleep");

    // Twenty awake seconds in the walk: rested.
    let sizing = Sizing {
        awake: AwakeClock::fake({
            let awake = Arc::clone(&awake);
            move || awake.fetch_add(10_000, std::sync::atomic::Ordering::SeqCst)
        }),
        ..sizing(vec![(a, None)])
    };
    let sized = sizing.run();
    assert!(sized.took >= Duration::from_secs(10), "{:?}", sized.took);
    daemon.last_disk_check = None;
    daemon.apply_sizing(sized).unwrap();
    assert!(daemon.sizes.rest_until.is_some(), "a long awake pass rests");
}
