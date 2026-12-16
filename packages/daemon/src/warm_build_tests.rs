//! The warm Rust build of checks (`warm_build`): what a check command gets,
//! that a check without it runs as before, and how the sweep keeps its
//! cache in bounds. The wrapper is a path no command runs: the commands only
//! print their environment.

use crate::checks_tests::{log_of, plan, start, worker_attempt, Dir};
use crate::*;

/// Prints what a command gets (and names cargo, as a Rust command would).
#[cfg(windows)]
const SHOW_WARM: &str = "echo wrapper=%RUSTC_WRAPPER%& echo cache=%SCCACHE_DIR%& echo size=%SCCACHE_CACHE_SIZE%& echo port=%SCCACHE_SERVER_PORT%& echo target=%CARGO_TARGET_DIR%& echo no cargo runs here";
#[cfg(not(windows))]
const SHOW_WARM: &str = "echo wrapper=$RUSTC_WRAPPER; echo cache=$SCCACHE_DIR; echo size=$SCCACHE_CACHE_SIZE; echo port=$SCCACHE_SERVER_PORT; echo target=$CARGO_TARGET_DIR; echo no cargo runs here";

/// The same without naming cargo.
#[cfg(windows)]
const SHOW_WRAPPER: &str = "echo wrapper=%RUSTC_WRAPPER%";
#[cfg(not(windows))]
const SHOW_WRAPPER: &str = "echo wrapper=$RUSTC_WRAPPER";

/// What `name` prints in a command that inherits it from this process.
fn inherited(name: &str) -> String {
    match std::env::var(name) {
        Ok(value) => value,
        Err(_) if cfg!(windows) => format!("%{name}%"),
        Err(_) => String::new(),
    }
}

/// The value a command printed for `key=`.
fn printed<'a>(log: &'a str, key: &str) -> Vec<&'a str> {
    log.lines()
        .filter_map(|line| line.trim().strip_prefix(&format!("{key}=")))
        .collect()
}

fn set_settings(daemon: &mut Daemon, settings: GlobalSettings) {
    daemon
        .journal
        .append(&Event::GlobalSettingsChanged { settings })
        .unwrap();
}

#[test]
fn a_check_command_gets_the_warm_build_and_keeps_the_checkouts_target_dir() {
    let dir = Dir::new("warm-on");
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let wrapper = dir.0.join("bin").join("sccache.exe");
    daemon.set_warm_build_wrapper(Some(wrapper.clone()));
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[SHOW_WARM, SHOW_WARM],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    let cache = dir
        .0
        .join("worktrees")
        .join(warm_build::WARM_BUILD_DIR)
        .join(&daemon.instance_id);
    let wrapper_text = wrapper.to_string_lossy().into_owned();
    let cache_text = cache.to_string_lossy().into_owned();
    assert_eq!(
        printed(&log, "wrapper"),
        [wrapper_text.as_str(); 2],
        "{log}"
    );
    assert_eq!(printed(&log, "cache"), [cache_text.as_str(); 2], "{log}");
    let size = format!("{}M", sambl_wire::DEFAULT_WARM_BUILD_MB);
    assert_eq!(printed(&log, "size"), [size.as_str(); 2], "{log}");
    // Each command its own sccache server.
    let ports = printed(&log, "port");
    assert_eq!(ports.len(), 2, "{log}");
    assert!(
        ports
            .iter()
            .all(|port| port.parse::<u16>().is_ok_and(|port| port > 0)),
        "{log}"
    );
    // cargo keeps the checkout's own target dir (kn-80948): the check sets
    // none, the command has whatever the daemon has.
    let target = inherited("CARGO_TARGET_DIR");
    assert_eq!(printed(&log, "target"), [target.as_str(); 2], "{log}");
    let line = format!(
        "# warm Rust build: RUSTC_WRAPPER={wrapper_text} with its cache in {cache_text} (at most {} MiB)",
        sambl_wire::DEFAULT_WARM_BUILD_MB
    );
    assert_eq!(log.matches(&line).count(), 1, "{log}");

    // A smaller cap and a folder of its own.
    let own = dir.0.join("warm");
    set_settings(
        &mut daemon,
        GlobalSettings {
            warm_build_mb: Some(512),
            warm_build_dir: Some(own.to_string_lossy().into_owned()),
            ..GlobalSettings::default()
        },
    );
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[SHOW_WARM],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert_eq!(
        printed(&log, "cache"),
        [own.to_string_lossy().into_owned()],
        "{log}"
    );
    assert_eq!(printed(&log, "size"), ["512M"], "{log}");
}

#[test]
fn a_check_without_the_warm_build_runs_as_before() {
    let dir = Dir::new("warm-off");
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let unchanged = |log: &str| {
        printed(log, "wrapper") == [inherited("RUSTC_WRAPPER")]
            && printed(log, "cache") == [inherited("SCCACHE_DIR")]
            && printed(log, "port") == [inherited("SCCACHE_SERVER_PORT")]
            && printed(log, "target") == [inherited("CARGO_TARGET_DIR")]
    };

    // A test daemon never looks for the machine's sccache: as before, not a
    // word of it in the log.
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[SHOW_WARM],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert!(unchanged(&log), "{log}");
    assert!(!log.contains("# warm Rust build"), "{log}");

    // No sccache found: the log says so where cargo runs.
    daemon.set_warm_build_wrapper(None);
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[SHOW_WARM],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert!(unchanged(&log), "{log}");
    assert!(
        log.contains("# warm Rust build: off: sccache is not on the daemon's PATH"),
        "{log}"
    );

    // Switched off with sccache there.
    daemon.set_warm_build_wrapper(Some(dir.0.join("sccache.exe")));
    set_settings(
        &mut daemon,
        GlobalSettings {
            warm_build_mb: Some(0),
            ..GlobalSettings::default()
        },
    );
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[SHOW_WARM],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert!(unchanged(&log), "{log}");
    assert!(
        log.contains("# warm Rust build: off (warm_build_mb 0)\n"),
        "{log}"
    );

    // On, but no command names cargo: the commands get it, the log keeps
    // quiet.
    set_settings(&mut daemon, GlobalSettings::default());
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[SHOW_WRAPPER],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert_eq!(
        printed(&log, "wrapper"),
        [dir.0.join("sccache.exe").to_string_lossy().into_owned()],
        "{log}"
    );
    assert!(!log.contains("# warm Rust build"), "{log}");
}

/// A check record running a command in `dir`, as `CheckStarted` keeps it.
fn running_check(run_id: &RunId, dir: &Path) -> Check {
    Check {
        id: "check-warm-1".into(),
        run_id: run_id.clone(),
        purpose: CheckPurpose::Attempt,
        stage_id: None,
        attempt_id: None,
        level: None,
        mode: None,
        commands: vec![CheckCommand {
            repo: String::new(),
            command: "cargo test -j 2".into(),
            dir: dir.to_string_lossy().into_owned(),
            kind: CheckStepKind::Test,
            remote: false,
            unchanged_since: None,
            knowledge: None,
            limits: CommandLimits::default(),
            inputs: Vec::new(),
            light: false,
        }],
        skipped: Vec::new(),
        commit: None,
        repo_commits: Vec::new(),
        trees: Vec::new(),
        full_requested: false,
        timeout_secs: 3600,
        memory_limit: 0,
        log_path: String::new(),
        started_at: Daemon::now_millis().to_string(),
        started_by: "daemon".into(),
        status: CheckState::Running,
        waiting_for: None,
        no_slot: None,
        host_wait: None,
        finished_at: None,
        duration_ms: None,
        failing_command: None,
        last_lines: None,
        memory_limit_hit: None,
        checkout_changes: None,
        not_reusable: None,
        results: Vec::new(),
        remote: None,
    }
}

/// Fill the cache folder with `bytes`.
fn fill(cache: &Path, bytes: usize) {
    std::fs::create_dir_all(cache.join("a").join("b")).unwrap();
    std::fs::write(cache.join("a").join("b").join("entry"), vec![0u8; bytes]).unwrap();
}

#[test]
fn the_sweep_keeps_the_warm_cache_in_bounds_and_never_takes_it_from_a_running_check() {
    let dir = Dir::new("warm-trim");
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    daemon.set_warm_build_wrapper(Some(dir.0.join("sccache.exe")));
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let capped = GlobalSettings {
        warm_build_mb: Some(1),
        ..GlobalSettings::default()
    };
    set_settings(&mut daemon, capped.clone());
    let cache = daemon.warm_sweep(&capped).dir;
    assert_eq!(
        cache,
        dir.0
            .join("worktrees")
            .join(warm_build::WARM_BUILD_DIR)
            .join(&daemon.instance_id)
    );

    // Under its cap (and a quarter): it stays.
    fill(&cache, 1 << 20);
    daemon.sweep_merged_worktrees();
    assert!(cache.join("a").exists(), "under the cap and a quarter");
    // Well past it (sccache keeps it under the cap; this is the backstop).
    fill(&cache, 2 << 20);
    daemon.sweep_merged_worktrees();
    assert!(!cache.exists(), "past the cap and a quarter");

    // Short of space it goes, under its cap too, but never while a check
    // runs: its commands may be using it.
    fill(&cache, 1000);
    daemon
        .journal
        .append(&Event::CheckStarted {
            check: running_check(&run.id, &dir.0),
        })
        .unwrap();
    daemon.sweep_now(true);
    assert!(cache.join("a").exists(), "a check runs");
    assert!(!daemon.claim_removal(&cache), "a check runs");
    assert!(!daemon.claim_removal(&cache.join("a")), "a check runs");
    daemon
        .journal
        .append(&Event::CheckFinished {
            finish: CheckFinish {
                check_id: "check-warm-1".into(),
                status: CheckState::Pass,
                finished_at: Daemon::now_millis().to_string(),
                duration_ms: 1,
                failing_command: None,
                last_lines: None,
                log_path: String::new(),
                memory_limit_hit: None,
                checkout_changes: None,
                not_reusable: None,
                results: Vec::new(),
                remote: None,
            },
        })
        .unwrap();
    // While a sweep outside the lock deletes it, a check that starts goes
    // without it.
    assert!(daemon.claim_removal(&cache));
    let warm = daemon.warm_build(&capped);
    assert!(
        matches!(&warm, warm_build::Warm::Off(why) if why.contains("is being deleted")),
        "{warm:?}"
    );
    daemon.release_removal(&cache);
    assert!(matches!(
        daemon.warm_build(&capped),
        warm_build::Warm::On(_)
    ));
    daemon.sweep_now(true);
    assert!(!cache.exists(), "short of space, no check running");

    // Switched off: the folder goes at the next sweep.
    fill(&cache, 1000);
    daemon.sweep_merged_worktrees();
    assert!(cache.exists(), "on, under its cap");
    set_settings(
        &mut daemon,
        GlobalSettings {
            warm_build_mb: Some(0),
            ..GlobalSettings::default()
        },
    );
    daemon.sweep_merged_worktrees();
    assert!(!cache.exists(), "the warm build is off");
}
