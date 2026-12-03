//! Checks on a remote check host (`check_host`, ADR-007), against the fake
//! ssh of `sambl-test-fakes`: it runs the host's side (the real runner
//! script, `git-receive-pack`, fake `systemd-run`/`systemctl`) locally in a
//! folder of the test's own. No real host, no network.

use crate::checks_tests::*;
use crate::*;
use std::time::{Duration, Instant};

/// A fake check host in a temp folder of its own; the fake ssh finds it by
/// the `<name>.dir` file in its remote root.
struct FakeHost {
    name: String,
    dir: Dir,
}

impl FakeHost {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let name = format!("{tag}-{}-{n}", std::process::id());
        let dir = Dir::new(&format!("fakehost-{tag}"));
        let root = sambl_test_fakes::fake_remote_root();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(format!("{name}.dir")),
            dir.0.to_string_lossy().as_bytes(),
        )
        .unwrap();
        Self { name, dir }
    }

    fn path(&self) -> &Path {
        &self.dir.0
    }

    fn destination(&self) -> String {
        format!("sambl@{}", self.name)
    }

    /// The host as the machine's settings name it: base folder below its
    /// folder, the fake's key pinned.
    fn host(&self) -> CheckHost {
        CheckHost {
            destination: self.destination(),
            port: None,
            host_key: Some(sambl_test_fakes::FAKE_HOST_KEY.into()),
            base_dir: sambl_test_fakes::sh_path(&self.path().join("srv")),
            slots: Some(2),
            memory_limit_mb: Some(2048),
            boot_wait_secs: None,
            identity_file: None,
            enabled: true,
            power: None,
            fallback: CheckHostFallback::Local,
            local_up_to: None,
        }
    }

    fn mark(&self, marker: &str, text: &str) {
        std::fs::write(self.path().join(marker), text).unwrap();
    }

    fn systemctl_log(&self) -> String {
        std::fs::read_to_string(self.path().join("systemctl.log")).unwrap_or_default()
    }

    /// The fake systemd-run started the unit of check `id`'s first step
    /// (it records the process right after starting it).
    fn unit_started(&self, id: &str) -> bool {
        let pid = format!("-{id}-0.pid");
        self.units().lines().any(|line| {
            line.split(':')
                .next()
                .is_some_and(|name| name.ends_with(&pid))
        })
    }

    /// The daemon asked to kill the unit of check `id`'s first step.
    fn kill_sent(&self, id: &str) -> bool {
        let scope = format!("-{id}-0.scope");
        self.systemctl_log()
            .lines()
            .any(|line| line.starts_with("--user kill -s KILL sambl-") && line.ends_with(&scope))
    }

    /// The fake systemctl found that unit still running and killed it.
    fn unit_killed(&self, id: &str) -> bool {
        let unit = format!("-{id}-0");
        self.systemctl_log()
            .lines()
            .any(|line| line.starts_with("killed sambl-") && line.ends_with(&unit))
    }

    /// The fake systemd-run's units: `<unit>.<pid|exit|props>: <content>`.
    fn units(&self) -> String {
        let Ok(entries) = std::fs::read_dir(self.path().join("units")) else {
            return "(no units)".into();
        };
        let mut lines: Vec<String> = entries
            .flatten()
            .map(|entry| {
                let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
                format!("{}: {}", entry.file_name().to_string_lossy(), text.trim())
            })
            .collect();
        lines.sort();
        lines.join("\n")
    }
}

impl Drop for FakeHost {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(
            sambl_test_fakes::fake_remote_root().join(format!("{}.dir", self.name)),
        );
    }
}

/// The machine's check host.
fn set_host(daemon: &mut Daemon, host: Option<CheckHost>) {
    daemon.execute(Command::SetCheckHost { host }).unwrap();
}

/// `run`'s workspace's override of the check host.
fn set_own(daemon: &mut Daemon, run: &Run, own: Option<WorkspaceCheckHost>) {
    daemon
        .execute(Command::WorkspaceSetCheckHost {
            workspace_id: workspace_key(&run.root, &run.id),
            host: own,
        })
        .unwrap();
}

/// A daemon on the fake ssh with a plan on a fresh repo of `dir`.
fn remote_plan(dir: &Dir, host: &FakeHost) -> (Daemon, Run, PathBuf) {
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    daemon.checks.ssh = Some(sambl_test_fakes::fake_ssh());
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    set_host(&mut daemon, Some(host.host()));
    (daemon, run, repo)
}

/// `settle_until` with room for a loaded machine: each remote check
/// starts a few `sh` processes, slow when many tests run at once.
fn settle_long(daemon: &mut Daemon, what: &str, done: impl Fn(&Daemon) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        daemon.stop_orphaned_checks();
        daemon.apply_check_results().unwrap();
        if done(daemon) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[allow(clippy::too_many_arguments)]
fn start_at(
    daemon: &mut Daemon,
    run: &Run,
    attempt: &str,
    agent: &AgentId,
    commands: &[&str],
    timeout_secs: Option<u64>,
    place: CheckWhere,
) -> Check {
    let (id, _, _) = daemon
        .start_attempt_check(
            &run.id,
            attempt,
            agent,
            None,
            false,
            commands.iter().map(|command| command.to_string()).collect(),
            timeout_secs,
            place,
            CommandLimits::default(),
        )
        .unwrap();
    daemon.journal.check(&id).unwrap().unwrap()
}

/// What `git` says about `repo` that a snapshot must not change.
fn untouched(repo: &Path) -> (String, String, String, Vec<u8>) {
    (
        git(repo, &["status", "--porcelain=v2", "--untracked-files=all"]),
        git(repo, &["rev-parse", "HEAD"]),
        git(repo, &["reflog", "--format=%H %gs"]),
        std::fs::read(repo.join(".git").join("index")).unwrap(),
    )
}

#[test]
fn a_remote_check_sees_uncommitted_and_untracked_files_and_leaves_the_checkout_alone() {
    let host = FakeHost::new("sync");
    let dir = Dir::new("remote-sync");
    let (mut daemon, run, repo) = remote_plan(&dir, &host);
    commit(&repo, "gone.txt", "to be deleted\n", "gone");
    commit(&repo, "crlf.txt", "one\r\ntwo\r\n", "crlf");
    // Modified, deleted, staged, untracked: none of it committed.
    std::fs::write(repo.join("readme.md"), "changed here\n").unwrap();
    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    std::fs::write(repo.join("staged.txt"), "staged\n").unwrap();
    git(&repo, &["add", "staged.txt"]);
    std::fs::write(repo.join("new.txt"), "untracked-content\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(repo.join("ignored.txt"), "never travels\n").unwrap();
    let before = untouched(&repo);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);

    let check = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &[
            "cat readme.md new.txt staged.txt",
            "test ! -e gone.txt && test ! -e ignored.txt && echo gone-and-ignored-stay-away",
            "echo kept-here",
        ],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert_eq!(
        check.remote,
        Some(CheckRemote {
            host: host.destination(),
            fallback: None
        })
    );
    assert!(check.commands.iter().all(|step| step.remote), "{check:?}");
    assert!(check
        .results
        .iter()
        .all(|result| result.host.as_deref() == Some(host.destination().as_str())));
    for text in [
        "changed here",
        "untracked-content",
        "staged",
        "gone-and-ignored-stay-away",
        "kept-here",
        &format!("# on {} in .", host.destination()),
        "synced to",
    ] {
        assert!(log.contains(text), "{text} missing from:\n{log}");
    }
    assert!(checks::summary_line(&check).contains(&format!("on {}", host.destination())));
    assert!(
        checks::report(&check).contains(&format!("pass in 0 s on {}", host.destination()))
            || checks::report(&check).contains(&format!(" on {}", host.destination()))
    );
    // The local checkout, its index, HEAD and reflog: as they were.
    assert_eq!(untouched(&repo), before);
    assert!(git(&repo, &["for-each-ref", "refs/sambl"]).is_empty());
    // The remote checkout holds the work tree as Git would commit it.
    let srv = host.path().join("srv");
    let checkouts: Vec<PathBuf> = std::fs::read_dir(&srv)
        .unwrap()
        .flatten()
        .map(|entry| entry.path().join("checkouts"))
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(checkouts.len(), 1, "{srv:?}");
    let remote = std::fs::read_dir(&checkouts[0])
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        std::fs::read_to_string(remote.join("new.txt")).unwrap(),
        "untracked-content\n"
    );
    assert!(!remote.join("gone.txt").exists());
    assert!(!remote.join("ignored.txt").exists());
    // Line endings normalized as Git commits them.
    let crlf = std::fs::read(remote.join("crlf.txt")).unwrap();
    assert!(!crlf.contains(&b'\r'), "{crlf:?}");
    // The memory cap went to systemd-run.
    let units = host.path().join("units");
    let props: String = std::fs::read_dir(&units)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "props"))
        .map(|entry| std::fs::read_to_string(entry.path()).unwrap())
        .collect();
    assert!(props.contains("MemoryMax=2048M"), "{props}");
    assert!(props.contains("RuntimeMaxSec="), "{props}");

    // A local-only command runs here, between remote ones.
    set_own(
        &mut daemon,
        &run,
        Some(WorkspaceCheckHost {
            local_commands: vec!["echo local-*".into()],
            ..WorkspaceCheckHost::default()
        }),
    );
    let mixed = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo remote-one", "echo local-two", "echo remote-three"],
        None,
        CheckWhere::Auto,
    );
    assert_eq!(mixed.status, CheckState::Pass, "{}", log_of(&mixed));
    let hosts: Vec<Option<String>> = mixed.results.iter().map(|r| r.host.clone()).collect();
    assert_eq!(
        hosts,
        [Some(host.destination()), None, Some(host.destination())]
    );
    // --where local: everything here, and the record says so.
    let here = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo all-here"],
        None,
        CheckWhere::Local,
    );
    assert_eq!(here.status, CheckState::Pass);
    assert!(here.results.iter().all(|result| result.host.is_none()));
    assert!(here
        .remote
        .unwrap()
        .fallback
        .unwrap()
        .contains("--where local"));

    // Off: the workspace behaves as one without a host.
    let mut off = host.host();
    off.enabled = false;
    set_host(&mut daemon, Some(off));
    let plain = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo plain"],
        None,
        CheckWhere::Auto,
    );
    assert_eq!(plain.status, CheckState::Pass);
    assert_eq!(plain.remote, None);
    assert!(plain.commands.iter().all(|step| !step.remote));
    assert!(plain.results.iter().all(|result| result.host.is_none()));
}

#[test]
fn remote_setup_runs_once_and_again_only_when_the_lockfile_changes() {
    let host = FakeHost::new("setup");
    let dir = Dir::new("remote-setup");
    let (mut daemon, run, repo) = remote_plan(&dir, &host);
    commit(&repo, "package-lock.json", "{\"v\": 1}\n", "lockfile");
    daemon
        .execute(Command::WorkspaceSetSetupCommand {
            workspace_id: workspace_key(&run.root, &run.id),
            repo: String::new(),
            command: "echo installing-dependencies".into(),
            timeout_secs: None,
        })
        .unwrap();
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let run_check = |daemon: &mut Daemon| {
        start_at(
            daemon,
            &run,
            &attempt,
            &agent,
            &["echo test-ran"],
            None,
            CheckWhere::Auto,
        )
    };

    let first = run_check(&mut daemon);
    assert_eq!(first.status, CheckState::Pass, "{}", log_of(&first));
    assert_eq!(first.commands[0].kind, CheckStepKind::Setup);
    assert!(first.commands[0].remote);
    assert_eq!(first.results[0].detail, None, "{:?}", first.results);
    assert_eq!(installs(&first), 1, "{}", log_of(&first));

    // Nothing changed: skipped, and the log says since when.
    let second = run_check(&mut daemon);
    assert_eq!(second.status, CheckState::Pass, "{}", log_of(&second));
    assert_eq!(
        second.results[0].detail.as_deref(),
        Some(format!("dependencies unchanged since {}", first.id).as_str())
    );
    assert_eq!(installs(&second), 0, "{}", log_of(&second));

    // An uncommitted lockfile change: it runs again.
    std::fs::write(repo.join("package-lock.json"), "{\"v\": 2}\n").unwrap();
    let third = run_check(&mut daemon);
    assert_eq!(third.status, CheckState::Pass, "{}", log_of(&third));
    assert_eq!(third.results[0].detail, None, "{:?}", third.results);
    assert_eq!(installs(&third), 1, "{}", log_of(&third));
    let fourth = run_check(&mut daemon);
    assert_eq!(
        fourth.results[0].detail.as_deref(),
        Some(format!("dependencies unchanged since {}", third.id).as_str())
    );
    // A failing setup is not recorded: the next check runs it again.
    set_own(
        &mut daemon,
        &run,
        Some(WorkspaceCheckHost {
            setup_commands: vec![RepoSetup {
                repo: String::new(),
                command: "echo broken-setup; exit 3".into(),
                timeout_secs: None,
            }],
            ..WorkspaceCheckHost::default()
        }),
    );
    for _ in 0..2 {
        let broken = run_check(&mut daemon);
        assert_eq!(broken.status, CheckState::Fail);
        assert_eq!(
            broken.results[0].detail.as_deref(),
            Some(format!("exited with code 3 on {}", host.destination()).as_str())
        );
    }
}

/// How often the setup command's output is in the check's log.
fn installs(check: &Check) -> usize {
    log_of(check)
        .lines()
        .filter(|line| line.trim() == "installing-dependencies")
        .count()
}

#[test]
fn a_timeout_or_a_cancel_kills_the_remote_command() {
    let host = FakeHost::new("kill");
    let dir = Dir::new("remote-kill");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);

    // The sync counts against the time limit too. On a loaded machine it
    // took up to 19 s, so the limit leaves the command time to start; should
    // it still not have, the kill must find nothing left to start.
    let began = Instant::now();
    let slow = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo started-remotely; sleep 600"],
        Some(30),
        CheckWhere::Auto,
    );
    let log = log_of(&slow);
    assert_eq!(slow.status, CheckState::Timeout, "{log}");
    // Ended by the limit, long before the command would have: a loaded full
    // suite took over 55 s for the sync, the 30 s and the kill.
    assert!(began.elapsed() < Duration::from_secs(240), "{log}");
    assert!(slow.results[0]
        .detail
        .as_deref()
        .unwrap()
        .starts_with("timed out after 30 s"));
    if host.unit_started(&slow.id) {
        assert!(
            log.lines().any(|line| line.trim() == "started-remotely"),
            "{log}"
        );
        // Killed over a second connection, before its ssh ended.
        assert!(
            host.unit_killed(&slow.id),
            "{}\n{}",
            host.systemctl_log(),
            host.units()
        );
    } else {
        // It never started: the kill went out all the same, and nothing
        // starts once the check is over.
        assert!(host.kill_sent(&slow.id), "{}", host.systemctl_log());
        std::thread::sleep(Duration::from_secs(2));
        assert!(!host.unit_started(&slow.id), "{}", host.units());
    }

    // A cancel, while serving, once the command really runs (its output
    // can show before the fake records the unit's process).
    daemon.serving = true;
    let running = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo started-remotely; sleep 600"],
        None,
        CheckWhere::Auto,
    );
    settle_long(&mut daemon, "the remote command to start", |_| {
        host.unit_started(&running.id)
    });
    daemon.cancel_check(&running.id, None).unwrap();
    settle_long(&mut daemon, "the cancel", |daemon| {
        check_of(daemon, &running.id).status.finished()
    });
    let cancelled = check_of(&daemon, &running.id);
    assert_eq!(cancelled.status, CheckState::Cancelled);
    // Killed over a second connection, by its unit, while it still ran.
    assert!(host.kill_sent(&running.id), "{}", host.systemctl_log());
    assert!(
        host.unit_killed(&running.id),
        "{}\n{}",
        host.systemctl_log(),
        host.units()
    );
}

#[test]
fn an_unreachable_or_changed_host_falls_back_to_this_pc_and_says_so() {
    let host = FakeHost::new("down");
    let dir = Dir::new("remote-down");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    host.mark("unreachable", "");

    let check = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo ran-anyway"],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert!(check.results.iter().all(|result| result.host.is_none()));
    let fallback = check.remote.clone().unwrap().fallback.unwrap();
    assert!(
        fallback.contains(&format!("{} cannot be reached", host.destination()))
            && fallback.contains("Connection timed out")
            && fallback.ends_with(": ran here"),
        "{fallback}"
    );
    assert!(log.contains("the commands placed there run here"), "{log}");
    assert!(log.contains("ran-anyway"), "{log}");
    assert!(checks::summary_line(&check).contains("on this PC"));
    assert!(checks::report(&check).contains(&fallback));

    // --where remote fails instead of running here.
    let strict = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo never-here"],
        None,
        CheckWhere::Remote,
    );
    assert_eq!(strict.status, CheckState::Fail);
    assert!(!log_of(&strict).contains("never-here\n"));
    assert!(strict
        .remote
        .unwrap()
        .fallback
        .unwrap()
        .contains("--where remote"));

    // A changed host key: here, plus an item for the user. The host is
    // down for a while after a failure: forget that, as a passing test of
    // it would.
    std::fs::remove_file(host.path().join("unreachable")).unwrap();
    host.mark("host-key", sambl_test_fakes::OTHER_HOST_KEY);
    daemon.checks.hosts = Default::default();
    let changed = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo key-changed"],
        None,
        CheckWhere::Auto,
    );
    assert_eq!(changed.status, CheckState::Pass, "{}", log_of(&changed));
    let fallback = changed.remote.unwrap().fallback.unwrap();
    assert!(
        fallback.contains("offers a host key other than the pinned one"),
        "{fallback}"
    );
    let item = daemon
        .snapshot()
        .unwrap()
        .attention
        .into_iter()
        .find(|item| item.kind.as_deref() == Some(ATTENTION_CHECK_HOST_KEY))
        .expect("a check-host-key item");
    assert_eq!(item.id, check_host_key_attention_id());
}

#[test]
fn remote_checks_run_while_the_local_heavy_slot_is_busy() {
    let host = FakeHost::new("slots");
    let dirs = [Dir::new("remote-slots-a"), Dir::new("remote-slots-b")];
    let (mut daemon, run_a, _) = remote_plan(&dirs[0], &host);
    let repo_b = repo_in(&dirs[1].0);
    // Another workspace, with no check host setting of its own: it uses
    // the machine's host, and shares its slots.
    let run_b = plan(&mut daemon, &repo_b, TestingSettings::default());
    assert_ne!(
        workspace_key(&run_a.root, &run_a.id),
        workspace_key(&run_b.root, &run_b.id)
    );
    let (local_attempt, local_agent) = named_attempt(&mut daemon, &run_a, "e2e", "agent-l");
    let (attempt_a, agent_a) = named_attempt(&mut daemon, &run_a, "build", "agent-a");
    let (attempt_b, agent_b) = named_attempt(&mut daemon, &run_b, "build", "agent-b");
    daemon.serving = true;

    // The one local heavy-job slot: taken by a check that runs here, for
    // as long as the remote ones take however loaded the machine is.
    let local = start_at(
        &mut daemon,
        &run_a,
        &local_attempt,
        &local_agent,
        &[UNTIL_CANCELLED],
        None,
        CheckWhere::Local,
    );
    assert_eq!(local.waiting_for, None);
    let a = start_at(
        &mut daemon,
        &run_a,
        &attempt_a,
        &agent_a,
        &["sleep 3; echo a-done"],
        None,
        CheckWhere::Auto,
    );
    let b = start_at(
        &mut daemon,
        &run_b,
        &attempt_b,
        &agent_b,
        &["sleep 3; echo b-done"],
        None,
        CheckWhere::Auto,
    );
    // Both remote checks start at once, on the host's two slots.
    assert_eq!((a.waiting_for.clone(), b.waiting_for.clone()), (None, None));
    // A third waits for a remote slot, not for the local one.
    let (attempt_c, agent_c) = named_attempt(&mut daemon, &run_b, "lint", "agent-c");
    let c = start_at(
        &mut daemon,
        &run_b,
        &attempt_c,
        &agent_c,
        &["echo c-done"],
        None,
        CheckWhere::Auto,
    );
    let waits = c.waiting_for.clone().expect("c waits");
    assert_eq!(
        waits,
        format!(
            "all 2 remote slots of {} are in use ({}, {})",
            host.destination(),
            a.id,
            b.id
        )
    );
    let reason = crate::waits::heavy_wait(&c, &waits);
    assert_eq!(
        reason,
        format!("check {} is queued: {waits}; it starts by itself", c.id)
    );
    settle_long(&mut daemon, "the remote checks", |daemon| {
        [&a.id, &b.id, &c.id]
            .iter()
            .all(|id| check_of(daemon, id).status.finished())
    });
    for id in [&a.id, &b.id, &c.id] {
        let check = check_of(&daemon, id);
        assert_eq!(check.status, CheckState::Pass, "{}", log_of(&check));
        assert_eq!(
            check.results[0].host.as_deref(),
            Some(host.destination().as_str())
        );
    }
    // All the while the local check held the local slot.
    assert_eq!(check_of(&daemon, &local.id).status, CheckState::Running);
    assert!(daemon.checks.running_any());
    daemon.cancel_check(&local.id, None).unwrap();
    settle_long(&mut daemon, "the local check", |daemon| {
        check_of(daemon, &local.id).status.finished()
    });
}

#[test]
fn the_verify_plan_stage_runs_its_checks_on_the_host() {
    let host = FakeHost::new("verify");
    let mut f = VerifyFixture::new("remote-verify", "cat work.txt", TestingSettings::default());
    f.daemon.checks.ssh = Some(sambl_test_fakes::fake_ssh());
    let run = f.run.clone();
    set_host(&mut f.daemon, Some(host.host()));
    set_own(
        &mut f.daemon,
        &run,
        Some(WorkspaceCheckHost {
            local_commands: vec!["echo lint-ok".into()],
            ..WorkspaceCheckHost::default()
        }),
    );
    let stage = f.run_verify();
    let check = checks(&f.daemon).pop().unwrap();
    assert_eq!(check.purpose, CheckPurpose::FinalVerification);
    assert_eq!(
        stage.status,
        StageStatus::Done,
        "{}",
        checks::report(&check)
    );
    let placed: Vec<(CheckStepKind, bool)> = check
        .commands
        .iter()
        .map(|step| (step.kind, step.remote))
        .collect();
    assert_eq!(
        placed,
        [
            (CheckStepKind::Merge, false),
            (CheckStepKind::Test, false),
            (CheckStepKind::Test, true),
            (CheckStepKind::Test, true),
        ]
    );
    // The plan's commit reached the host: `cat work.txt` printed it.
    assert!(log_of(&check).contains("work\n"), "{}", log_of(&check));
    f.finish();
}

#[test]
fn checks_after_landing_run_on_the_host_in_a_shared_remote_checkout() {
    let host = FakeHost::new("landed");
    let after = TestingSettings {
        final_verification: FinalVerification {
            mode: Some(FinalVerificationMode::FullSuites),
            when: Some(FinalVerificationWhen::AfterLanding),
        },
        ..TestingSettings::default()
    };
    let mut f = VerifyFixture::new("remote-after-landing", "cat work.txt", after);
    f.daemon.checks.ssh = Some(sambl_test_fakes::fake_ssh());
    let run = f.run.clone();
    set_host(&mut f.daemon, Some(host.host()));
    let work = f.work.clone();
    set_status(&mut f.daemon, &run.id, &work, StageStatus::Skipped);
    land(&mut f.daemon, &run.id);
    let check = checks(&f.daemon).pop().expect("a check after landing");
    assert_eq!(check.purpose, CheckPurpose::AfterLanding);
    assert_eq!(check.status, CheckState::Pass, "{}", log_of(&check));
    assert!(check
        .results
        .iter()
        .all(|result| result.host.as_deref() == Some(host.destination().as_str())));
    assert!(log_of(&check).lines().any(|line| line == "work"));
    // Every after-landing check of the workspace reuses one remote checkout.
    let checkouts: Vec<String> = std::fs::read_dir(host.path().join("srv"))
        .unwrap()
        .flatten()
        .flat_map(|ws| {
            std::fs::read_dir(ws.path().join("checkouts"))
                .into_iter()
                .flatten()
        })
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(checkouts.len(), 1, "{checkouts:?}");
    assert!(checkouts[0].starts_with("after-landing-"), "{checkouts:?}");
    f.finish();
}

// Power control (ADR-007 section 7) against the fake Scaleway API of
// `sambl-test-fakes`: it keeps the fake host unreachable while its server
// does not run.

const ZONE: &str = "nl-ams-1";
const SERVER: &str = "11111111-2222-3333-4444-555555555555";
const SCW_TOKEN: &str = "scw-fake-token-7d1e9a04c2b6";

/// The fake host, powered by a Scaleway server in `power_on` mode.
fn powered(host: &FakeHost, power_on: PowerOn) -> CheckHost {
    CheckHost {
        boot_wait_secs: Some(90),
        power: Some(PowerSettings {
            provider: PowerProvider::Scaleway {
                zone: ZONE.into(),
                server_id: SERVER.into(),
            },
            power_on,
            idle_minutes: None,
        }),
        ..host.host()
    }
}

/// A plan whose workspace's check host is behind the fake API, its server
/// in `state`; the daemon's token file holds the fake's token.
fn powered_plan(
    dir: &Dir,
    host: &FakeHost,
    state: &str,
    power_on: PowerOn,
) -> (Daemon, Run, sambl_test_fakes::FakeScaleway) {
    let fake = sambl_test_fakes::FakeScaleway::start(ZONE, SERVER, SCW_TOKEN, state)
        .with_host(host.path());
    let (mut daemon, run, _) = remote_plan(dir, host);
    daemon.checks.scaleway_api = Some(fake.url());
    daemon.checks.boot_poll = Some(Duration::from_millis(200));
    let token = daemon.check_hosts_dir().join(SCALEWAY_TOKEN_FILE);
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(&token, format!("SCW_SECRET_KEY={SCW_TOKEN}\n")).unwrap();
    set_host(&mut daemon, Some(powered(host, power_on)));
    (daemon, run, fake)
}

fn power_view(daemon: &Daemon) -> CheckHostPower {
    daemon.check_host_power_view().unwrap()
}

/// Run the power round's API calls now, as the maintenance thread would
/// (`now` stands for a later time).
fn power_round_at(daemon: &mut Daemon, now: Instant) -> usize {
    let jobs = daemon.power_jobs_at(now).unwrap();
    let offs = jobs.iter().filter(|job| job.powers_off()).count();
    for job in jobs {
        job.run();
    }
    daemon.sync_power_attention().unwrap();
    offs
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn remote_checks_power_the_host_on_once_and_run_there() {
    let host = FakeHost::new("power-on");
    let dir = Dir::new("remote-power-on");
    let (mut daemon, run, fake) = powered_plan(&dir, &host, "stopped", PowerOn::Auto);
    fake.boot_after_reads(3);
    let (attempt_a, agent_a) = named_attempt(&mut daemon, &run, "build", "agent-a");
    let (attempt_b, agent_b) = named_attempt(&mut daemon, &run, "lint", "agent-b");
    daemon.serving = true;

    // Two checks need the stopped host at once: one poweron between them.
    let a = start_at(
        &mut daemon,
        &run,
        &attempt_a,
        &agent_a,
        &["echo a-ran-there"],
        None,
        CheckWhere::Auto,
    );
    let b = start_at(
        &mut daemon,
        &run,
        &attempt_b,
        &agent_b,
        &["echo b-ran-there"],
        None,
        CheckWhere::Auto,
    );
    settle_long(&mut daemon, "the checks on the powered host", |daemon| {
        [&a.id, &b.id]
            .iter()
            .all(|id| check_of(daemon, id).status.finished())
    });
    for id in [&a.id, &b.id] {
        let check = check_of(&daemon, id);
        let log = log_of(&check);
        assert_eq!(check.status, CheckState::Pass, "{log}");
        assert_eq!(check.remote.as_ref().unwrap().fallback, None, "{log}");
        assert_eq!(
            check.results[0].host.as_deref(),
            Some(host.destination().as_str())
        );
    }
    let logs = log_of(&check_of(&daemon, &a.id)) + &log_of(&check_of(&daemon, &b.id));
    assert!(
        logs.contains(&format!("powering on Scaleway server {SERVER} in {ZONE}")),
        "{logs}"
    );
    assert_eq!(fake.actions(), ["poweron"], "{:?}", fake.requests());
    assert!(fake.requests().iter().all(|request| request.token_ok));
    assert_eq!(fake.state(), "running");
    let view = power_view(&daemon);
    assert_eq!(view.state, Some(PowerStatus::Up), "{view:?}");
    assert!(view.token_set);
    assert_eq!(view.power_on, Some(PowerOn::Auto));
    assert_eq!(view.idle_minutes, Some(30));
    assert!(!logs.contains(SCW_TOKEN));
}

#[test]
fn an_idle_host_powers_off_but_not_while_a_check_or_a_plan_runs() {
    let host = FakeHost::new("power-idle");
    let dir = Dir::new("remote-power-idle");
    let (mut daemon, run, fake) = powered_plan(&dir, &host, "stopped", PowerOn::Auto);
    let later = || Instant::now() + Duration::from_secs(31 * 60);

    // A stage starts: the host boots.
    daemon.power_on_for_run(&run.id);
    wait_for("the power-on of a starting stage", || {
        fake.actions() == ["poweron"]
    });
    wait_for("the server running", || {
        let _ = daemon.check_host_power(PowerAction::Status).unwrap();
        fake.state() == "running"
    });

    let (attempt, agent) = named_attempt(&mut daemon, &run, "build", "agent-i");
    daemon.serving = true;
    let check = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["sleep 4; echo slow-done"],
        None,
        CheckWhere::Auto,
    );
    // While it runs, the host stays on whatever the clock says.
    let view = power_view(&daemon);
    assert_eq!(
        view.kept_on_by.as_deref(),
        Some(format!("{} runs there", check.id).as_str()),
        "{view:?}"
    );
    assert_eq!(power_round_at(&mut daemon, later()), 0);
    settle_long(&mut daemon, "the remote check", |daemon| {
        check_of(daemon, &check.id).status.finished()
    });
    assert_eq!(check_of(&daemon, &check.id).status, CheckState::Pass);
    // Its plan still runs (an active attempt): still on.
    let view = power_view(&daemon);
    assert_eq!(
        view.kept_on_by.as_deref(),
        Some(format!("plan {} is running", run.id.0).as_str())
    );
    assert_eq!(power_round_at(&mut daemon, later()), 0);
    assert_eq!(fake.actions(), ["poweron"]);

    // The plan stops: before the idle time nothing happens, after it the
    // server is powered off, once.
    daemon
        .journal
        .append(&Event::AttemptFinished {
            attempt_id: attempt.clone(),
            status: AttemptStatus::Succeeded,
            finished_at: "2".into(),
            exit_reason: None,
        })
        .unwrap();
    assert_eq!(power_round_at(&mut daemon, Instant::now()), 0);
    let view = power_view(&daemon);
    assert_eq!(view.kept_on_by, None);
    assert!(view.idle_off_at.is_some(), "{view:?}");
    assert_eq!(power_round_at(&mut daemon, later()), 1);
    assert_eq!(fake.actions(), ["poweron", "poweroff"]);
    assert_eq!(power_view(&daemon).state, Some(PowerStatus::Stopping));
    let view = daemon.check_host_power(PowerAction::Status).unwrap();
    assert_eq!(fake.state(), "stopped");
    assert_eq!(view.state, Some(PowerStatus::Off));
    // Off stays off: no second poweroff.
    power_round_at(&mut daemon, later());
    assert_eq!(fake.actions(), ["poweron", "poweroff"]);
    assert!(fake.requests().iter().all(|request| request.token_ok));
}

#[test]
fn api_errors_fall_back_to_this_pc_with_one_item_and_never_show_the_token() {
    let host = FakeHost::new("power-fail");
    let dir = Dir::new("remote-power-fail");
    let (mut daemon, run, fake) = powered_plan(&dir, &host, "stopped", PowerOn::Auto);
    // The API echoes the token in its error: it must go no further.
    let echo = format!(r#"{{"message":"key {SCW_TOKEN} is not allowed here","type":"denied"}}"#);
    fake.fail_with(Some((403, &echo)));
    let (attempt, agent) = worker_attempt(&mut daemon, &run);

    let first = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo ran-here"],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&first);
    assert_eq!(first.status, CheckState::Pass, "{log}");
    assert!(first.results.iter().all(|result| result.host.is_none()));
    let fallback = first.remote.clone().unwrap().fallback.unwrap();
    assert!(
        fallback.contains("powering it on failed")
            && fallback.contains("answered 403")
            && fallback.contains("<token>"),
        "{fallback}"
    );
    // A second check falls back too; still one item.
    let second = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo ran-here-again"],
        None,
        CheckWhere::Auto,
    );
    assert_eq!(second.status, CheckState::Pass, "{}", log_of(&second));
    daemon.sync_power_attention().unwrap();
    daemon.sync_power_attention().unwrap();
    let items: Vec<AttentionItem> = daemon
        .snapshot()
        .unwrap()
        .attention
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_CHECK_HOST_POWER))
        .collect();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].id, check_host_power_attention_id());
    assert!(
        items[0].label.contains("answered 403"),
        "{}",
        items[0].label
    );
    let view = power_view(&daemon);
    assert_eq!(view.state, Some(PowerStatus::Error));

    // The token is nowhere: check logs, the snapshot (journal), the view.
    let snapshot = serde_json::to_string(&daemon.snapshot().unwrap()).unwrap();
    for (what, text) in [
        ("the first log", log_of(&first)),
        ("the second log", log_of(&check_of(&daemon, &second.id))),
        ("the snapshot", snapshot),
        ("the view", serde_json::to_string(&view).unwrap()),
    ] {
        assert!(!text.contains(SCW_TOKEN), "the token is in {what}:\n{text}");
    }

    // The API works again: the next look clears the item.
    fake.fail_with(None);
    power_round_at(&mut daemon, Instant::now() + Duration::from_secs(6 * 60));
    assert!(!daemon
        .snapshot()
        .unwrap()
        .attention
        .iter()
        .any(|item| item.kind.as_deref() == Some(ATTENTION_CHECK_HOST_POWER)));
    assert_eq!(power_view(&daemon).state, Some(PowerStatus::Off));
    // Nothing but state reads and power-ons was ever sent.
    assert!(fake.actions().iter().all(|action| action == "poweron"));
}

#[test]
fn ask_mode_powers_on_only_once_the_brief_is_answered() {
    let host = FakeHost::new("power-ask");
    let dir = Dir::new("remote-power-ask");
    let (mut daemon, run, fake) = powered_plan(&dir, &host, "stopped", PowerOn::Ask);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    daemon.serving = true;
    // A stage start does not power it on in Ask mode.
    daemon.power_on_for_run(&run.id);

    let check = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo approved-ran-there"],
        None,
        CheckWhere::Auto,
    );
    let open_brief = |daemon: &Daemon| {
        daemon
            .journal
            .open_briefs()
            .unwrap()
            .into_iter()
            .find(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_CHECK_HOST_POWER_ON))
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let brief = loop {
        daemon.sync_power_attention().unwrap();
        if let Some(brief) = open_brief(&daemon) {
            break brief;
        }
        assert!(Instant::now() < deadline, "no power-on brief");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(brief.title.contains(&check.id), "{}", brief.title);
    assert_eq!(fake.actions(), Vec::<String>::new());
    daemon
        .execute(Command::BriefAnswer {
            brief_id: brief.id.clone(),
            answer: BriefAnswer {
                action: Some("power-on".into()),
                ..BriefAnswer::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    settle_long(&mut daemon, "the approved check", |daemon| {
        check_of(daemon, &check.id).status.finished()
    });
    let done = check_of(&daemon, &check.id);
    assert_eq!(done.status, CheckState::Pass, "{}", log_of(&done));
    assert_eq!(done.remote.clone().unwrap().fallback, None);
    assert!(log_of(&done).contains("asked you to approve powering on"));
    assert_eq!(fake.actions(), ["poweron"]);
    daemon.sync_power_attention().unwrap();
    assert!(open_brief(&daemon).is_none());
}

#[test]
fn a_workspace_that_turns_the_host_off_runs_every_check_here() {
    let host = FakeHost::new("off");
    let dir = Dir::new("remote-off");
    let (mut daemon, run, _) = remote_plan(&dir, &host);
    set_own(
        &mut daemon,
        &run,
        Some(WorkspaceCheckHost {
            enabled: false,
            ..WorkspaceCheckHost::default()
        }),
    );
    assert!(daemon
        .check_host_target(&daemon.workspace_settings_of(&run))
        .is_none());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let check = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo ran-here"],
        None,
        CheckWhere::Auto,
    );
    assert_eq!(check.status, CheckState::Pass, "{}", log_of(&check));
    assert_eq!(check.remote, None);
    assert!(check.commands.iter().all(|step| !step.remote), "{check:?}");
    assert!(check.results.iter().all(|result| result.host.is_none()));
    assert!(!log_of(&check).contains("# on "), "{}", log_of(&check));
    // On again with nothing of its own: no override is kept.
    set_own(&mut daemon, &run, Some(WorkspaceCheckHost::default()));
    assert_eq!(daemon.workspace_settings_of(&run).check_host, None);
    assert!(daemon
        .check_host_target(&daemon.workspace_settings_of(&run))
        .is_some());
}

#[test]
fn a_journal_with_a_workspace_check_host_opens_with_it_as_the_machines() {
    let dir = Dir::new("check-host-migrate");
    let path = dir.0.join("journal.db");
    let repo = repo_in(&dir.0);
    let other_root = dir.0.join("other");
    std::fs::create_dir_all(&other_root).unwrap();
    let old_power = PowerSettings {
        provider: PowerProvider::Scaleway {
            zone: "nl-ams-1".into(),
            server_id: "00000000-1111-4222-8333-444444444444".into(),
        },
        power_on: PowerOn::Ask,
        idle_minutes: Some(20),
    };
    let (run, other) = {
        let mut daemon = Daemon::open(&path).unwrap();
        let run = plan(&mut daemon, &repo, TestingSettings::default());
        let other = plan(&mut daemon, &other_root, TestingSettings::default());
        let workspace_id = workspace_key(&run.root, &run.id);
        // The settings as a daemon from before the machine-wide host kept
        // them: the whole host inside the workspace's settings.
        let old = serde_json::json!({
            "workspace_id": workspace_id,
            "setup_commands": [{"repo": "", "command": "npm ci"}],
            "check_host": {
                "destination": "sambl@203.0.113.20",
                "host_key": sambl_test_fakes::FAKE_HOST_KEY,
                "base_dir": "/home/sambl/sambl",
                "slots": 2,
                "memory_limit_mb": 12288,
                "local_commands": ["node scripts/verify-*-e2e.mjs"],
                "setup_commands": [{"repo": "", "command": "npm ci --legacy-peer-deps"}],
                "boot_wait_secs": 600,
                "identity_file": "C:\\keys\\id_ed25519",
                "enabled": true,
                "power": serde_json::to_value(&old_power).unwrap(),
            }
        });
        let settings: WorkspaceSettings = serde_json::from_value(old).unwrap();
        daemon
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })
            .unwrap();
        daemon
            .journal
            .append(&Event::AttentionUpserted {
                item: AttentionItem {
                    id: format!("{ATTENTION_CHECK_HOST_KEY}:{workspace_id}"),
                    label: "old key item".into(),
                    kind: Some(ATTENTION_CHECK_HOST_KEY.into()),
                    ..AttentionItem::default()
                },
            })
            .unwrap();
        (run, other)
    };
    let check = |daemon: &Daemon| {
        let host = daemon.journal.global_settings().unwrap().check_host;
        assert_eq!(
            host,
            Some(CheckHost {
                destination: "sambl@203.0.113.20".into(),
                port: None,
                host_key: Some(sambl_test_fakes::FAKE_HOST_KEY.into()),
                base_dir: "/home/sambl/sambl".into(),
                slots: Some(2),
                memory_limit_mb: Some(12288),
                boot_wait_secs: Some(600),
                identity_file: Some("C:\\keys\\id_ed25519".into()),
                enabled: true,
                power: Some(old_power.clone()),
                fallback: CheckHostFallback::Local,
                local_up_to: None,
            })
        );
        let settings = daemon.workspace_settings_of(&run);
        assert_eq!(
            settings.check_host,
            Some(WorkspaceCheckHost {
                enabled: true,
                local_commands: vec!["node scripts/verify-*-e2e.mjs".into()],
                setup_commands: vec![RepoSetup {
                    repo: String::new(),
                    command: "npm ci --legacy-peer-deps".into(),
                    timeout_secs: None,
                }],
                legacy_host: None,
            })
        );
        assert_eq!(settings.setup_commands.len(), 1, "{settings:?}");
        // Both workspaces use the one host now.
        for run in [&run, &other] {
            let target = daemon
                .check_host_target(&daemon.workspace_settings_of(run))
                .expect("a target");
            assert_eq!(target.destination, "sambl@203.0.113.20");
        }
        let attention = daemon.journal.attention().unwrap();
        assert!(
            attention
                .iter()
                .all(|item| item.kind.as_deref() != Some(ATTENTION_CHECK_HOST_KEY)),
            "{attention:?}"
        );
    };
    let events = {
        let daemon = Daemon::open(&path).unwrap();
        check(&daemon);
        daemon
            .journal
            .count_events("global-settings-changed")
            .unwrap()
    };
    // A second open finds nothing left to move.
    let daemon = Daemon::open(&path).unwrap();
    check(&daemon);
    assert_eq!(
        daemon
            .journal
            .count_events("global-settings-changed")
            .unwrap(),
        events
    );
}

#[test]
fn a_second_workspace_host_does_not_replace_the_machines() {
    let dir = Dir::new("check-host-migrate-two");
    let path = dir.0.join("journal.db");
    let repo = repo_in(&dir.0);
    let machine = CheckHost {
        destination: "sambl@box-a".into(),
        port: None,
        host_key: None,
        base_dir: "/srv/a".into(),
        slots: None,
        memory_limit_mb: None,
        boot_wait_secs: None,
        identity_file: None,
        enabled: true,
        power: None,
        fallback: CheckHostFallback::Local,
        local_up_to: None,
    };
    let run = {
        let mut daemon = Daemon::open(&path).unwrap();
        daemon
            .execute(Command::SetCheckHost {
                host: Some(machine.clone()),
            })
            .unwrap();
        let run = plan(&mut daemon, &repo, TestingSettings::default());
        let old = serde_json::json!({
            "workspace_id": workspace_key(&run.root, &run.id),
            "check_host": {
                "destination": "sambl@box-b",
                "base_dir": "/srv/b",
                "enabled": false,
            }
        });
        let settings: WorkspaceSettings = serde_json::from_value(old).unwrap();
        daemon
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })
            .unwrap();
        run
    };
    let daemon = Daemon::open(&path).unwrap();
    assert_eq!(
        daemon.journal.global_settings().unwrap().check_host,
        Some(machine)
    );
    assert_eq!(daemon.workspace_settings_of(&run).check_host, None);
}

// VERIFY_OUT copied back and the remote trim (ADR-007 sections 3 and 4).

/// A local command that prints a file of the remote step 0's VERIFY_OUT,
/// as copied back next to its own.
#[cfg(windows)]
const SHOW_REMOTE_OUT: &str = r#"type "%VERIFY_OUT%\..\0\shots\a.png""#;
#[cfg(not(windows))]
const SHOW_REMOTE_OUT: &str = r#"cat "$VERIFY_OUT/../0/shots/a.png""#;

#[test]
fn a_remote_commands_verify_out_lands_in_the_local_out_dir() {
    let host = FakeHost::new("out");
    let dir = Dir::new("remote-out");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    set_own(
        &mut daemon,
        &run,
        Some(WorkspaceCheckHost {
            local_commands: vec![SHOW_REMOTE_OUT.into()],
            ..WorkspaceCheckHost::default()
        }),
    );
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let check = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &[
            r#"mkdir -p "$VERIFY_OUT/shots" && echo remote-pixels > "$VERIFY_OUT/shots/a.png" && echo '{"ok":true}' > "$VERIFY_OUT/report.json""#,
            SHOW_REMOTE_OUT,
            // The copy of this one fails: the host stops answering once
            // the command is done. The command still passed.
            r#"echo lost > "$VERIFY_OUT/lost.txt" && touch "$FAKE_HOST_DIR/unreachable""#,
        ],
        None,
        CheckWhere::Auto,
    );
    let _ = std::fs::remove_file(host.path().join("unreachable"));
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    let hosts: Vec<bool> = check.results.iter().map(|r| r.host.is_some()).collect();
    assert_eq!(hosts, [true, false, true], "{log}");
    // The local step read what the remote one wrote.
    assert!(
        log.lines().any(|line| line.trim() == "remote-pixels"),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            "# VERIFY_OUT copied back from {}",
            host.destination()
        )),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            "# could not copy VERIFY_OUT back from {}:",
            host.destination()
        )) && log.contains("Connection timed out"),
        "{log}"
    );
    // Nothing of the copied one stays on the host.
    let leftover: Vec<PathBuf> = std::fs::read_dir(host.path().join("srv"))
        .unwrap()
        .flatten()
        .map(|ws| ws.path().join("out"))
        .filter(|out| out.is_dir())
        .flat_map(|out| std::fs::read_dir(out).unwrap().flatten())
        .flat_map(|instance| std::fs::read_dir(instance.path()).unwrap().flatten())
        .flat_map(|check| std::fs::read_dir(check.path()).unwrap().flatten())
        .map(|entry| entry.path())
        .collect();
    assert!(
        leftover.iter().all(|path| path.ends_with("2")),
        "{leftover:?}"
    );
}

/// The remote checkouts on `host`: `<ws>/<key>`.
fn remote_checkouts(host: &FakeHost) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(host.path().join("srv"))
        .unwrap()
        .flatten()
        .flat_map(|ws| {
            let name = ws.file_name().to_string_lossy().into_owned();
            std::fs::read_dir(ws.path().join("checkouts"))
                .into_iter()
                .flatten()
                .flatten()
                .map(move |entry| format!("{name}/{}", entry.file_name().to_string_lossy()))
        })
        .collect();
    found.sort();
    found
}

/// A file last used `days` ago.
fn aged(path: &Path, days: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "cached").unwrap();
    let at = std::time::SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_accessed(at).set_modified(at))
        .unwrap();
}

#[test]
fn upkeep_trims_remote_checkouts_of_gone_local_ones_and_old_caches_only_while_the_host_is_up() {
    let host = FakeHost::new("trim");
    let dir = Dir::new("remote-trim");
    let (mut daemon, run, repo) = remote_plan(&dir, &host);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let calls = || {
        std::fs::read_to_string(host.path().join("ssh-calls.log"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    // Nothing is known of the host yet: no trim, not even a connection.
    daemon.checks.trim_at = None;
    let looked = Instant::now();
    assert!(daemon.check_host_trim().is_none());
    assert_eq!(calls(), 0);
    // It looks again a minute later, not an hour.
    let next = daemon
        .checks
        .trim_at
        .expect("the next look")
        .duration_since(looked);
    assert!(
        (Duration::from_secs(60)..Duration::from_secs(70)).contains(&next),
        "{next:?}"
    );

    // The live checkout's remote one, from a check.
    let live = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo live"],
        None,
        CheckWhere::Auto,
    );
    assert_eq!(live.status, CheckState::Pass, "{}", log_of(&live));
    // A second local checkout synced there, then removed here.
    let gone = repo_in(&dir.0.join("gone-parent"));
    let target = daemon
        .check_host_target(&daemon.workspace_settings_of(&run))
        .unwrap();
    let gone_key = check_host::checkout_key(&gone);
    check_host::sync::sync(
        &target,
        "check-gone",
        &gone_key,
        Some(&gone),
        &[(String::new(), gone.clone())],
    )
    .unwrap();
    let live_key = format!("{}/{}", target.ws, check_host::checkout_key(&repo));
    let gone_key = format!("{}/{gone_key}", target.ws);
    assert_eq!(remote_checkouts(&host), {
        let mut both = vec![live_key.clone(), gone_key.clone()];
        both.sort();
        both
    });
    std::fs::rename(&gone, dir.0.join("moved-away")).unwrap();
    // Package caches: one unused for 20 days, one fresh.
    let cache = host.path().join("srv").join("cache").join("npm");
    aged(&cache.join("old.tgz"), 20);
    aged(&cache.join("fresh.tgz"), 1);

    // Within that minute it does not look, even with the host up. The
    // minute is set here: the check run and sync above can take longer
    // than a real one on a loaded machine.
    daemon.checks.trim_at = Some(Instant::now() + Duration::from_secs(60));
    assert!(daemon.check_host_trim().is_none());
    // Once it is over, it trims.
    daemon.checks.trim_at = None;
    let job = daemon.check_host_trim().expect("a trim: the host is up");
    // Not again before the hour is over.
    assert!(daemon.check_host_trim().is_none());
    let disk = job.run().unwrap();
    assert_eq!(remote_checkouts(&host), std::slice::from_ref(&live_key));
    let (ws, key) = gone_key.split_once('/').unwrap();
    assert!(!host
        .path()
        .join("srv")
        .join(ws)
        .join("state")
        .join(key)
        .exists());
    assert!(!cache.join("old.tgz").exists());
    assert!(cache.join("fresh.tgz").exists());
    assert_eq!(disk.removed_checkouts, 1, "{disk:?}");
    assert_eq!(disk.removed_cache_files, 1, "{disk:?}");
    assert!(disk.used_mb.is_some() && disk.free_mb.is_some(), "{disk:?}");
    // `sambl check-host` shows it.
    assert_eq!(power_view(&daemon).disk, Some(disk));
    // The live checkout still works.
    let again = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo still-live"],
        None,
        CheckWhere::Auto,
    );
    assert_eq!(again.status, CheckState::Pass, "{}", log_of(&again));
    assert!(again.results.iter().all(|result| result.host.is_some()));

    // A host that went down: no trim, no connection.
    host.mark("unreachable", "");
    let host_id = daemon.machine_host_target().unwrap().host_id;
    daemon.checks.hosts.forget(&host_id);
    let down = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo here"],
        None,
        CheckWhere::Auto,
    );
    assert!(down.results.iter().all(|result| result.host.is_none()));
    let before = calls();
    daemon.checks.trim_at = None;
    assert!(daemon.check_host_trim().is_none());
    assert!(daemon.check_host_trim_job().is_none());
    assert_eq!(calls(), before);
}

// Fallback wait (ADR-007 section 6a): heavy checks wait for a host that
// cannot be used instead of running on this PC.

/// The host with fallback wait.
fn waiting_host(host: &FakeHost, local_up_to: Option<TestLevel>) -> CheckHost {
    CheckHost {
        fallback: CheckHostFallback::Wait,
        local_up_to,
        ..host.host()
    }
}

/// A worker check at `level` (serving: it runs on a thread).
fn start_level(
    daemon: &mut Daemon,
    run: &Run,
    (attempt, agent): (&str, &AgentId),
    level: TestLevel,
    commands: &[&str],
    place: CheckWhere,
) -> Check {
    let (id, _, _) = daemon
        .start_attempt_check(
            &run.id,
            attempt,
            agent,
            Some(level),
            false,
            commands.iter().map(|command| command.to_string()).collect(),
            None,
            place,
            CommandLimits::default(),
        )
        .unwrap();
    check_of(daemon, &id)
}

fn printed(check: &Check, line: &str) -> bool {
    log_of(check).lines().any(|printed| printed.trim() == line)
}

#[test]
fn with_fallback_wait_heavy_checks_wait_for_a_down_host_and_small_ones_run_here() {
    let host = FakeHost::new("wait");
    let dir = Dir::new("remote-wait");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    daemon.checks.wait_poll = Some(Duration::from_secs(1));
    set_host(&mut daemon, Some(waiting_host(&host, None)));
    let (small_attempt, small_agent) = named_attempt(&mut daemon, &run, "small", "agent-s");
    let (local_attempt, local_agent) = named_attempt(&mut daemon, &run, "local", "agent-l");
    let (heavy_attempt, heavy_agent) = named_attempt(&mut daemon, &run, "heavy", "agent-h");
    host.mark("unreachable", "");
    daemon.serving = true;

    let began = Instant::now();
    // Hotfix (at or below local_up_to, default hotfix) and --where local
    // run here at once; affected waits for the host.
    let small = start_level(
        &mut daemon,
        &run,
        (&small_attempt, &small_agent),
        TestLevel::Hotfix,
        &["echo small-here"],
        CheckWhere::Auto,
    );
    let local = start_level(
        &mut daemon,
        &run,
        (&local_attempt, &local_agent),
        TestLevel::Full,
        &["echo local-here"],
        CheckWhere::Local,
    );
    let heavy = start_level(
        &mut daemon,
        &run,
        (&heavy_attempt, &heavy_agent),
        TestLevel::Affected,
        &["echo heavy-there"],
        CheckWhere::Auto,
    );
    assert!(
        log_of(&small).contains("at level hotfix this check runs here if it cannot be used"),
        "{}",
        log_of(&small)
    );
    assert!(
        log_of(&heavy).contains("this check waits for it (fallback wait)"),
        "{}",
        log_of(&heavy)
    );
    settle_long(
        &mut daemon,
        "the small checks, and the heavy one waiting",
        |daemon| {
            check_of(daemon, &small.id).status.finished()
                && check_of(daemon, &local.id).status.finished()
                && check_of(daemon, &heavy.id).host_wait.is_some()
        },
    );
    for (id, line) in [(&small.id, "small-here"), (&local.id, "local-here")] {
        let check = check_of(&daemon, id);
        assert_eq!(check.status, CheckState::Pass, "{}", log_of(&check));
        assert!(check.results.iter().all(|result| result.host.is_none()));
        assert!(printed(&check, line), "{}", log_of(&check));
    }
    let fallback = check_of(&daemon, &small.id)
        .remote
        .unwrap()
        .fallback
        .unwrap();
    assert!(fallback.ends_with(": ran here"), "{fallback}");

    let waiting = check_of(&daemon, &heavy.id);
    assert_eq!(waiting.status, CheckState::Running);
    let wait = waiting.host_wait.clone().unwrap();
    assert_eq!(wait.host, host.destination());
    assert!(
        wait.reason
            .contains(&format!("{} cannot be reached", host.destination())),
        "{wait:?}"
    );
    assert_eq!(wait.probe_every_secs, 1);
    assert!(wait.down_since.parse::<u64>().unwrap() > 0);
    assert_eq!(
        waiting.waiting_for.as_deref(),
        Some(format!("the check host {} ({})", wait.host, wait.reason).as_str())
    );
    assert_eq!(waiting.remote.clone().unwrap().fallback, None);
    let log = log_of(&waiting);
    assert!(log.contains("the host's fallback is wait"), "{log}");
    assert!(!printed(&waiting, "heavy-there"), "{log}");

    // It keeps waiting through several probes.
    let until = Instant::now() + Duration::from_secs(4);
    while Instant::now() < until {
        daemon.apply_check_results().unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(check_of(&daemon, &heavy.id).status, CheckState::Running);
    assert!(!printed(&waiting, "heavy-there"));

    // The host answers: it runs there, and the wait was no run time.
    std::fs::remove_file(host.path().join("unreachable")).unwrap();
    settle_long(&mut daemon, "the heavy check", |daemon| {
        check_of(daemon, &heavy.id).status.finished()
    });
    let done = check_of(&daemon, &heavy.id);
    let log = log_of(&done);
    assert_eq!(done.status, CheckState::Pass, "{log}");
    assert!(printed(&done, "heavy-there"), "{log}");
    assert!(done
        .results
        .iter()
        .all(|result| result.host.as_deref() == Some(host.destination().as_str())));
    assert_eq!((done.host_wait, done.waiting_for), (None, None));
    assert!(log.contains("the check host answers after"), "{log}");
    assert!(log.contains("waiting for the check host"), "{log}");
    assert!(
        done.duration_ms.unwrap() + 4000 <= began.elapsed().as_millis() as u64,
        "{} ms of {:?}",
        done.duration_ms.unwrap(),
        began.elapsed()
    );
}

#[test]
fn a_check_waiting_for_its_host_can_be_cancelled_and_fallback_local_runs_here() {
    let host = FakeHost::new("wait-cancel");
    let dir = Dir::new("remote-wait-cancel");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    daemon.checks.wait_poll = Some(Duration::from_secs(1));
    set_host(
        &mut daemon,
        Some(waiting_host(&host, Some(TestLevel::ChangeOnly))),
    );
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    host.mark("unreachable", "");
    daemon.serving = true;

    let check = start_level(
        &mut daemon,
        &run,
        (&attempt, &agent),
        TestLevel::Affected,
        &["echo never-ran"],
        CheckWhere::Auto,
    );
    settle_long(&mut daemon, "the check to wait for its host", |daemon| {
        check_of(daemon, &check.id).host_wait.is_some()
    });
    daemon.cancel_check(&check.id, None).unwrap();
    settle_long(&mut daemon, "the cancel", |daemon| {
        check_of(daemon, &check.id).status.finished()
    });
    let cancelled = check_of(&daemon, &check.id);
    let log = log_of(&cancelled);
    assert_eq!(cancelled.status, CheckState::Cancelled, "{log}");
    assert_eq!(
        cancelled.results[0].detail.as_deref(),
        Some("cancelled while waiting for the check host")
    );
    assert_eq!((cancelled.host_wait, cancelled.waiting_for), (None, None));
    assert!(!printed(&check, "never-ran"), "{log}");
    assert!(
        log.contains("# cancelled while waiting for the check host"),
        "{log}"
    );

    // Change-only is at or below local_up_to here: it runs here at once.
    let small = start_level(
        &mut daemon,
        &run,
        (&attempt, &agent),
        TestLevel::ChangeOnly,
        &["echo lint-here"],
        CheckWhere::Auto,
    );
    settle_long(&mut daemon, "the change-only check", |daemon| {
        check_of(daemon, &small.id).status.finished()
    });
    let small = check_of(&daemon, &small.id);
    assert_eq!(small.status, CheckState::Pass, "{}", log_of(&small));
    assert!(printed(&small, "lint-here"));

    // Fallback local (the default) behaves as before: here, and says so.
    set_host(&mut daemon, Some(host.host()));
    let here = start_level(
        &mut daemon,
        &run,
        (&attempt, &agent),
        TestLevel::Full,
        &["echo ran-anyway"],
        CheckWhere::Auto,
    );
    settle_long(&mut daemon, "the fallback local check", |daemon| {
        check_of(daemon, &here.id).status.finished()
    });
    let here = check_of(&daemon, &here.id);
    assert_eq!(here.status, CheckState::Pass, "{}", log_of(&here));
    assert!(here.host_wait.is_none());
    assert!(printed(&here, "ran-anyway"));
    let fallback = here.remote.unwrap().fallback.unwrap();
    assert!(
        fallback.contains("cannot be reached") && fallback.ends_with(": ran here"),
        "{fallback}"
    );
}

#[test]
fn a_verify_plan_check_waits_for_the_host_and_runs_there_once_it_answers() {
    let host = FakeHost::new("verify-wait");
    let mut f = VerifyFixture::new(
        "remote-verify-wait",
        "cat work.txt",
        TestingSettings::default(),
    );
    f.daemon.checks.ssh = Some(sambl_test_fakes::fake_ssh());
    f.daemon.checks.wait_poll = Some(Duration::from_secs(1));
    // Even with every level allowed here, a Verify plan check waits.
    set_host(
        &mut f.daemon,
        Some(waiting_host(&host, Some(TestLevel::Full))),
    );
    host.mark("unreachable", "");
    f.daemon.serving = true;
    let stage = f.run_verify();
    settle_long(&mut f.daemon, "the Verify plan check to wait", |daemon| {
        checks(daemon)
            .last()
            .is_some_and(|check| check.host_wait.is_some())
    });
    let waiting = checks(&f.daemon).pop().unwrap();
    assert_eq!(waiting.purpose, CheckPurpose::FinalVerification);
    assert_eq!(waiting.status, CheckState::Running);

    std::fs::remove_file(host.path().join("unreachable")).unwrap();
    settle_long(&mut f.daemon, "the Verify plan check", |daemon| {
        check_of(daemon, &waiting.id).status.finished()
    });
    let done = check_of(&f.daemon, &waiting.id);
    assert_eq!(done.status, CheckState::Pass, "{}", log_of(&done));
    assert!(done
        .results
        .iter()
        .filter(|result| done.commands[result.index as usize].kind != CheckStepKind::Merge)
        .all(|result| result.host.as_deref() == Some(host.destination().as_str())));
    assert!(log_of(&done).contains("work\n"), "{}", log_of(&done));
    let stage = f
        .daemon
        .journal
        .stage(&f.run.id, &stage.id)
        .unwrap()
        .unwrap();
    assert_eq!(stage.status, StageStatus::Done);
    f.finish();
}

#[test]
fn remote_commands_get_each_repos_plan_base_and_can_diff_against_it() {
    let host = FakeHost::new("bases");
    let root =
        crate::tests::multi_repo_workspace("remote-bases", &["acme-booking", "acme-web"], &[]);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.checks.ssh = Some(sambl_test_fakes::fake_ssh());
    set_host(&mut daemon, Some(host.host()));
    let run_id =
        crate::tests::plan_on(&mut daemon, &root, "remote-bases", WorktreePolicy::Isolated);
    let (attempt, agent, _) =
        crate::tests::repo_attempt(&mut daemon, &run_id, "work", &["acme-booking", "acme-web"]);
    let checkout = crate::tests::attempt_of(&daemon, &attempt)
        .worktree
        .unwrap();
    let app = checkout
        .repos
        .iter()
        .find(|repo| repo.repo == "acme-booking")
        .unwrap();
    let app_dir = Path::new(&app.path);
    commit(app_dir, "feature.ts", "feature\n", "feature");
    // Not committed: it travels in the snapshot, on top of HEAD.
    std::fs::write(app_dir.join("wip.ts"), "wip\n").unwrap();
    let app_main = git(&root.join("acme-booking"), &["rev-parse", "main"]);
    let az_main = git(&root.join("acme-web"), &["rev-parse", "main"]);
    let run = daemon.run_by_id(&run_id).unwrap();

    let check = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &[
            "echo app=$SAMBL_BASE_ACME_BOOKING az=$SAMBL_BASE_ACME_WEB one=${SAMBL_BASE-unset}",
            "cd acme-booking && git diff --name-only $SAMBL_BASE_ACME_BOOKING HEAD && git merge-base $SAMBL_BASE_ACME_BOOKING HEAD",
        ],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert!(check
        .results
        .iter()
        .all(|result| result.host.as_deref() == Some(host.destination().as_str())));
    assert!(
        log.contains(&format!("app={app_main} az={az_main} one=unset")),
        "{log}"
    );
    let listed: Vec<&str> = log.lines().map(str::trim).collect();
    assert!(listed.contains(&"feature.ts"), "{log}");
    assert!(listed.contains(&"wip.ts"), "{log}");
    assert!(listed.contains(&app_main.as_str()), "{log}");
    assert!(!log.contains("is not set"), "{log}");
    crate::tests::remove_multi_repo(&daemon, &root, &run_id);
}

// A remote step's own limits (`check_host::watch`): the no-output watchdog
// and the per-command limit, both in awake time.

/// `daemon`'s awake clock as a fake that stands still until the test moves
/// it (the returned milliseconds).
fn still_clock(daemon: &mut Daemon) -> std::sync::Arc<std::sync::atomic::AtomicU64> {
    let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    daemon.checks.awake = {
        let now = std::sync::Arc::clone(&now);
        crate::awake::AwakeClock::fake(move || now.load(std::sync::atomic::Ordering::SeqCst))
    };
    now
}

#[test]
fn a_silent_remote_command_is_stopped_after_its_no_output_limit_of_awake_time() {
    let host = FakeHost::new("silent");
    let dir = Dir::new("remote-silent");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let now = still_clock(&mut daemon);
    daemon.checks.step_limits = Some(crate::check_host::StepLimits {
        no_output: Some(Duration::from_secs(60)),
        command: None,
    });
    daemon.serving = true;
    // A few lines, then silence while a child of it lives on.
    let command = "(while :; do echo x >> \"$HOME/silent-ticks\"; sleep 1; done) & \
                   echo first-line; echo 'Executed 5542 of 10605 hung-spec'; sleep 300";
    let silent = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &[command, "echo second-ran"],
        None,
        CheckWhere::Auto,
    );
    settle_long(&mut daemon, "the remote command's output", |_| {
        log_of(&silent).contains("hung-spec") && host.ticks("silent-ticks") > 0
    });
    // Wall time passes, awake time does not (the PC asleep): no stop.
    std::thread::sleep(Duration::from_secs(3));
    daemon.apply_check_results().unwrap();
    assert!(!check_of(&daemon, &silent.id).status.finished());
    assert!(!host.kill_sent(&silent.id), "{}", host.systemctl_log());

    now.fetch_add(61_000, std::sync::atomic::Ordering::SeqCst);
    settle_long(&mut daemon, "the watchdog", |daemon| {
        check_of(daemon, &silent.id).status.finished()
    });
    let stopped = check_of(&daemon, &silent.id);
    let log = log_of(&stopped);
    assert_eq!(stopped.status, CheckState::Timeout, "{log}");
    assert_eq!(
        stopped.results[0].detail.as_deref(),
        Some(
            format!(
                "no output for 1 min in {}; last output: Executed 5542 of 10605 hung-spec",
                crate::check_host::watch::short(command)
            )
            .as_str()
        ),
        "{log}"
    );
    // A failed command ends the check: the next one does not run.
    assert_eq!(stopped.results.len(), 1, "{log}");
    assert!(!log.contains("second-ran"), "{log}");
    assert!(
        log.contains(
            "# last output before it was stopped:\n# | first-line\n# | Executed 5542 of 10605 hung-spec\n"
        ),
        "{log}"
    );
    // `sambl check status` shows the step's detail.
    assert!(
        checks::summary_line(&stopped).contains("no output for 1 min"),
        "{}",
        checks::summary_line(&stopped)
    );
    // Killed over a second connection, the child included.
    assert!(host.kill_sent(&silent.id), "{}", host.systemctl_log());
    assert!(host.ticks_stopped("silent-ticks"), "{}", host.units());
}

#[test]
fn a_remote_commands_own_no_output_limit_beats_the_workspace_setting() {
    let host = FakeHost::new("own-limit");
    let dir = Dir::new("remote-own-limit");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let now = still_clock(&mut daemon);
    // The testing settings decide, not a test override.
    daemon.checks.step_limits = None;
    daemon
        .execute(Command::WorkspaceSetTesting {
            workspace_id: workspace_key(&run.root, &run.id),
            testing: TestingSettings {
                no_output_minutes: Some(30),
                ..Default::default()
            },
        })
        .unwrap();
    daemon.serving = true;
    let bare = "echo own-limit-hung; sleep 300";
    let silent = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &[&format!("[sambl no-output=2] {bare}"), "echo second-ran"],
        None,
        CheckWhere::Auto,
    );
    assert_eq!(silent.commands[0].command, bare);
    assert_eq!(silent.commands[0].limits.no_output_minutes, Some(2));
    assert!(silent.commands[1].limits.is_unset());
    settle_long(&mut daemon, "the remote command's output", |_| {
        // The line it printed, not the log header naming the command.
        log_of(&silent)
            .lines()
            .any(|line| line.trim() == "own-limit-hung")
    });
    // Short of its own 2 min: it runs on.
    now.fetch_add(119_000, std::sync::atomic::Ordering::SeqCst);
    std::thread::sleep(Duration::from_secs(2));
    daemon.apply_check_results().unwrap();
    assert!(!check_of(&daemon, &silent.id).status.finished());

    // Past its own 2 min, far short of the workspace's 30.
    now.fetch_add(2_000, std::sync::atomic::Ordering::SeqCst);
    settle_long(&mut daemon, "the command's own watchdog", |daemon| {
        check_of(daemon, &silent.id).status.finished()
    });
    let stopped = check_of(&daemon, &silent.id);
    let log = log_of(&stopped);
    assert_eq!(stopped.status, CheckState::Timeout, "{log}");
    assert_eq!(
        stopped.results[0].detail.as_deref(),
        Some(format!("no output for 2 min in {bare}; last output: own-limit-hung").as_str()),
        "{log}"
    );
    assert!(stopped.results[0].host.is_some(), "{stopped:?}");
    assert!(!log.contains("second-ran"), "{log}");
    // The log names the limits that applied and where they came from.
    assert!(
        log.contains("# step limits: no output 30 min (workspace), command limit off (built-in)\n"),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            "# command 1 `{bare}` has its own: no output 2 min, command limit off\n"
        )),
        "{log}"
    );
    assert!(log.contains(&format!("\n$ {bare}\n")), "{log}");
    assert!(
        checks::summary_line(&stopped).contains("no output for 2 min"),
        "{}",
        checks::summary_line(&stopped)
    );
    assert!(host.kill_sent(&silent.id), "{}", host.systemctl_log());
}

#[test]
fn a_printing_remote_command_outlives_the_watchdog_but_not_its_own_limit() {
    let host = FakeHost::new("chatty");
    let dir = Dir::new("remote-chatty");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);

    // A line every 200 ms for longer than the no-output limit: it runs to
    // its end.
    daemon.checks.step_limits = Some(crate::check_host::StepLimits {
        no_output: Some(Duration::from_secs(15)),
        command: None,
    });
    let printing = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["i=0; while [ $i -lt 120 ]; do echo tick-$i; sleep 0.2; i=$((i+1)); done"],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&printing);
    assert_eq!(printing.status, CheckState::Pass, "{log}");
    assert!(log.lines().any(|line| line.trim() == "tick-119"), "{log}");
    assert!(printing.results[0].duration_ms > 15_000, "{printing:?}");

    // Its own limit stops it while the check's deadline is far away; a
    // failed command ends the check, so the next one does not run.
    daemon.checks.step_limits = Some(crate::check_host::StepLimits {
        no_output: None,
        command: Some(Duration::from_secs(15)),
    });
    let command = "i=0; while :; do echo tick-$i; i=$((i+1)); sleep 0.2; done";
    let began = Instant::now();
    let limited = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &[command, "echo second-ran"],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&limited);
    assert_eq!(limited.status, CheckState::Timeout, "{log}");
    assert!(limited.timeout_secs >= 600, "{limited:?}");
    assert!(began.elapsed() < Duration::from_secs(300));
    let detail = limited.results[0].detail.clone().unwrap();
    assert!(
        detail.starts_with(&format!(
            "{command} ran past its 15 s limit; last output: tick-"
        )),
        "{detail}\n{log}"
    );
    assert_eq!(limited.results.len(), 1, "{log}");
    assert!(!log.contains("second-ran"), "{log}");
    assert!(
        log.contains("# last output before it was stopped:\n# | tick-"),
        "{log}"
    );
    assert!(host.kill_sent(&limited.id), "{}", host.systemctl_log());
}

// macOS hosts (ADR-007 section 10). The fake host pretends to be a Mac by
// its `darwin` marker: its fake `uname`, `ps` (Git for Windows' ps has no
// `-o`) and `sysctl` say so. Process groups are real: Git for Windows' sh
// and perl start them and `kill -KILL -<pgid>` kills them. RSS is not: the
// fake ps gives every process the host's `rss-kb`, so a test drives the
// soft memory cap by that file instead of allocating gigabytes.

impl FakeHost {
    /// A fake Mac: no systemd user manager either.
    fn mac(tag: &str) -> Self {
        let host = FakeHost::new(tag);
        host.mark("darwin", "");
        host.mark("no-systemd-user", "");
        host
    }

    /// The runner's `units` folder (macOS: `<unit>.pgid` while one runs).
    fn units_dir(&self) -> PathBuf {
        self.path().join("srv").join("units")
    }

    fn pgid_files(&self) -> Vec<String> {
        std::fs::read_dir(self.units_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.ends_with(".pgid"))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Bytes in `home/<name>`, which a command's child appends to each
    /// second while it lives.
    fn ticks(&self, name: &str) -> u64 {
        std::fs::metadata(self.path().join("home").join(name))
            .map(|meta| meta.len())
            .unwrap_or(0)
    }

    /// The ticks file `name` grew no more over 4 s: its writer is dead.
    fn ticks_stopped(&self, name: &str) -> bool {
        let before = self.ticks(name);
        std::thread::sleep(Duration::from_secs(4));
        self.ticks(name) == before
    }
}

/// A command whose child appends to `home/<name>` each second, forever.
fn ticking(name: &str) -> String {
    format!("(while :; do echo x >> \"$HOME/{name}\"; sleep 1; done) & echo started-remotely; sleep 300")
}

/// A daemon whose machine host is `host`, its runner installed by a probe,
/// and the target the daemon calls it through.
fn probed_target(host: &FakeHost) -> (Daemon, crate::check_host::HostTarget) {
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.checks.ssh = Some(sambl_test_fakes::fake_ssh());
    set_host(&mut daemon, Some(host.host()));
    let target = daemon.machine_host_target().unwrap();
    crate::check_host::probe(&target).unwrap();
    (daemon, target)
}

/// A child's pipe, read to its end on a thread of its own from the start:
/// a full pipe never stalls the child, and a pipe that some leftover
/// process keeps open cannot hang the test.
struct PipeText(std::sync::mpsc::Receiver<String>);

impl PipeText {
    fn read(pipe: Option<impl std::io::Read + Send + 'static>) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
        });
        Self(receiver)
    }

    /// All of it, once it closed by `deadline`.
    fn by(&self, deadline: Instant) -> Option<String> {
        self.0
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()
    }
}

/// The runner's `run` on `target` as the daemon calls it, its stdin (the
/// lifeline) kept open. Every process of the fake host's side is in its
/// reap job (ssh starts suspended until it is), so a step that does not
/// end kills them all and fails naming the step, instead of hanging.
struct RunnerRun {
    child: std::process::Child,
    lifeline: Option<std::process::ChildStdin>,
    out: PipeText,
    err: PipeText,
    tree: Option<sambl_natives::job::ReapJob>,
}

impl RunnerRun {
    fn start(
        target: &crate::check_host::HostTarget,
        unit: &str,
        cmd: &str,
        mem: &str,
        runtime: &str,
    ) -> Self {
        use std::io::Write;
        let ssh = target.ssh().unwrap();
        let checkout = "k1";
        let mut command = ssh.command(
            crate::check_host::ssh::HostKeys::Pinned,
            &ssh.known_hosts,
            &target.runner("run"),
        );
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let (mut child, tree) = crate::check_host::ssh::spawn_in_tree(command).unwrap();
        let out = PipeText::read(child.stdout.take());
        let err = PipeText::read(child.stderr.take());
        let mut lifeline = child.stdin.take();
        let header = crate::check_host::ssh::header(&[
            ("ws", &target.ws),
            ("key", checkout),
            ("unit", unit),
            ("cmd", cmd),
            ("check", "check-1"),
            ("instance", &target.instance),
            ("index", "0"),
            ("mem", mem),
            ("runtime", runtime),
        ]);
        let stdin = lifeline.as_mut().unwrap();
        stdin.write_all(&header).unwrap();
        stdin.flush().unwrap();
        Self {
            child,
            lifeline,
            out,
            err,
            tree,
        }
    }

    /// Its stdout and stderr once it ended by itself within `limit` and
    /// left nothing holding them; else it fails, naming `step`.
    fn ended(mut self, step: &str, limit: Duration) -> (String, String) {
        let deadline = Instant::now() + limit;
        while self.child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let left = self.kill_tree();
                panic!("{step}: the runner's run did not end within {limit:?}; {left}");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(self.lifeline.take());
        // ssh ended: its pipes close unless a process of the run's side
        // outlived it.
        let closed = Instant::now() + Duration::from_secs(20);
        match (self.out.by(closed), self.err.by(closed)) {
            (Some(out), Some(err)) => (out, err),
            (out, err) => {
                let left = self.kill_tree();
                panic!(
                    "{step}: ssh ended but its {} stayed open for 20 s; {left}\nstdout: {}\nstderr: {}",
                    match (&out, &err) {
                        (None, None) => "stdout and stderr",
                        (None, _) => "stdout",
                        _ => "stderr",
                    },
                    out.as_deref().unwrap_or("(still open)"),
                    err.as_deref().unwrap_or("(still open)"),
                );
            }
        }
    }

    /// Name the processes left in its tree, then kill them all.
    fn kill_tree(&mut self) -> String {
        let Some(tree) = self.tree.take() else {
            return "no reap job".into();
        };
        let left = tree.live().unwrap_or_default();
        let _ = tree.terminate();
        let _ = self.child.kill();
        format!("left running (now killed): {}", process_names(&left))
    }
}

/// `name (pid)` of each process in `pids` that still runs.
fn process_names(pids: &[u32]) -> String {
    if pids.is_empty() {
        return "none".into();
    }
    let listed = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    pids.iter()
        .map(|pid| {
            let name = listed.lines().find_map(|line| {
                let mut cells = line.split("\",\"");
                let name = cells.next()?.trim_start_matches('"');
                (cells.next()? == pid.to_string()).then(|| name.to_string())
            });
            format!("{} ({pid})", name.as_deref().unwrap_or("?"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Call runner `verb` on `target` with `fields`.
fn runner_call(
    target: &crate::check_host::HostTarget,
    verb: &str,
    fields: &[(&str, &str)],
) -> String {
    let ssh = target.ssh().unwrap();
    let reply = crate::check_host::ssh::call(
        ssh.command(
            crate::check_host::ssh::HostKeys::Pinned,
            &ssh.known_hosts,
            &target.runner(verb),
        ),
        &crate::check_host::ssh::header(fields),
        Duration::from_secs(60),
    )
    .unwrap();
    assert!(reply.ok(), "{verb}: {}", reply.ssh_error());
    reply.text()
}

#[test]
fn a_mac_host_passes_the_probe_without_systemd_and_reports_its_case_sensitivity() {
    let host = FakeHost::mac("mac-probe");
    let (mut daemon, target) = probed_target(&host);
    let probe = crate::check_host::probe(&target).unwrap();
    assert_eq!(probe.os.as_deref(), Some("darwin"));
    assert_eq!(probe.ps.as_deref(), Some("ok"));
    // Git for Windows has perl: the runner starts groups with setsid.
    assert_eq!(probe.group.as_deref(), Some("setsid"));
    assert_eq!(probe.memory_mb, Some(16384));
    assert!(probe.disk_free_mb.is_some());
    // The fake's base folder is on NTFS, which ignores case.
    assert_eq!(probe.case_sensitive, Some(false));
    assert_eq!(probe.systemd, None);
    assert!(probe.missing().is_empty(), "{:?}", probe.missing());
    // No systemd tool was called.
    assert_eq!(host.systemctl_log(), "");
    assert!(!host.path().join("units").exists(), "{}", host.units());

    let report = daemon.check_host_test(None).unwrap();
    assert!(report.ok, "{report:?}");
    assert_eq!(report.os.as_deref(), Some("darwin"));
    assert_eq!(report.case_sensitive, Some(false));
    assert!(!report.systemd);
    assert!(report.missing.is_empty());

    // The same host as Linux: the systemd path, and its probe as before.
    std::fs::remove_file(host.path().join("darwin")).unwrap();
    let error = crate::check_host::probe(&target).unwrap_err();
    assert!(
        error.reason.contains("loginctl enable-linger"),
        "{}",
        error.reason
    );
    std::fs::remove_file(host.path().join("no-systemd-user")).unwrap();
    let linux = crate::check_host::probe(&target).unwrap();
    assert_eq!(
        (linux.os, linux.case_sensitive, linux.group),
        (None, None, None)
    );
    assert_eq!(linux.systemd.as_deref(), Some("ok"));
    let report = daemon.check_host_test(None).unwrap();
    assert_eq!(report.os.as_deref(), Some("linux"));
    assert!(report.systemd);
}

#[test]
fn a_mac_probe_names_what_is_missing_with_the_fix() {
    let probe = crate::check_host::Probe::parse(
        "runner=ok\nos=darwin\ngit=\nps=ps: illegal option -- o\ngroup=none (job-control left process 5 in group '1')\nmem_mb=16384\nfree_mb=90000\ncase_sensitive=yes\n",
    );
    assert_eq!(probe.case_sensitive, Some(true));
    let problem = probe.problem("albin@mac").unwrap();
    for part in [
        "albin@mac (macOS) lacks git (brew install git, or xcode-select --install)",
        "`ps -A -o pgid=,rss=` said: ps: illegal option -- o",
        "a way to start a process group of its own (none (job-control",
        "perl with POSIX",
    ] {
        assert!(problem.contains(part), "{part:?} not in {problem}");
    }
    assert!(!problem.contains("systemd"), "{problem}");
    let ready = crate::check_host::Probe::parse(
        "runner=ok\nos=darwin\ngit=git version 2.39.5\nps=ok\ngroup=job-control\nfree_mb=90000\n",
    );
    assert_eq!(ready.problem("albin@mac"), None);
    let full = crate::check_host::Probe::parse(
        "runner=ok\nos=darwin\ngit=git version 2.39.5\nps=ok\ngroup=setsid\nfree_mb=100\n",
    );
    assert!(full
        .problem("albin@mac")
        .unwrap()
        .contains("under 5 GiB free"));
    // Linux: as before.
    let linux = crate::check_host::Probe::parse(
        "runner=ok\ngit=git version 2.43.0\nsystemd=ok\nmem_mb=8000\n",
    );
    assert!(!linux.is_darwin());
    assert_eq!(linux.problem("sambl@box"), None);
}

#[test]
fn on_a_mac_the_runner_kills_the_whole_group_at_a_kill_the_lifeline_eof_the_time_limit_and_reap() {
    let host = FakeHost::mac("mac-kill");
    let (_daemon, target) = probed_target(&host);
    std::fs::create_dir_all(
        host.path()
            .join("srv")
            .join(&target.ws)
            .join("checkouts")
            .join("k1"),
    )
    .unwrap();
    let unit = |n: usize| format!("sambl-{}-check-{n}-0", target.instance);
    let started = |unit: &str, ticks: &str| {
        wait_for("the command's group and its child", || {
            host.pgid_files().contains(&format!("{unit}.pgid")) && host.ticks(ticks) > 0
        })
    };

    // Output and exit code; nothing is left of the unit after.
    let plain = RunnerRun::start(
        &target,
        &unit(1),
        "echo out-line; sh -c 'echo child-line; echo err-line >&2'; uname -s; exit 3",
        "2048",
        "120",
    );
    let (out, err) = plain.ended("plain run", Duration::from_secs(60));
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["out-line", "child-line", "err-line", "Darwin"],
        "{err}"
    );
    assert!(err.contains("SAMBL-REMOTE cap soft-rss"), "{err}");
    assert!(err.contains("SAMBL-REMOTE oom 0 peak "), "{err}");
    assert!(err.contains("SAMBL-REMOTE exit 3"), "{err}");
    assert!(host.pgid_files().is_empty(), "{:?}", host.pgid_files());

    // `kill <unit>` over a second connection: the group, the command's
    // child too, dies; the run ends by itself with 137.
    let run = RunnerRun::start(&target, &unit(2), &ticking("t2"), "2048", "120");
    started(&unit(2), "t2");
    let said = runner_call(&target, "kill", &[("unit", &unit(2))]);
    assert_eq!(said.trim(), format!("killed {}", unit(2)));
    let (out, err) = run.ended("kill", Duration::from_secs(60));
    assert!(out.contains("started-remotely"), "{out}");
    assert!(err.contains("SAMBL-REMOTE exit 137"), "{err}");
    assert!(host.ticks_stopped("t2"));
    assert!(host.pgid_files().is_empty(), "{:?}", host.pgid_files());

    // The lifeline: the daemon's connection closes.
    let mut run = RunnerRun::start(&target, &unit(3), &ticking("t3"), "2048", "120");
    started(&unit(3), "t3");
    drop(run.lifeline.take());
    let (_, err) = run.ended("lifeline EOF", Duration::from_secs(60));
    assert!(err.contains("SAMBL-REMOTE exit 137"), "{err}");
    assert!(host.ticks_stopped("t3"));

    // The runner's own time limit (the daemon passes its rest + 60 s).
    let began = Instant::now();
    let run = RunnerRun::start(&target, &unit(4), &ticking("t4"), "2048", "3");
    let (_, err) = run.ended("time limit", Duration::from_secs(60));
    assert!(
        err.contains("SAMBL-REMOTE error the time limit of 3 s on the host was reached"),
        "{err}"
    );
    assert!(err.contains("SAMBL-REMOTE exit 137"), "{err}");
    assert!(began.elapsed() < Duration::from_secs(40));
    assert!(host.ticks_stopped("t4"));

    // A kill before the command starts keeps it from starting.
    runner_call(&target, "kill", &[("unit", &unit(5))]);
    let run = RunnerRun::start(&target, &unit(5), &ticking("t5"), "2048", "120");
    let (_, err) = run.ended("kill before start", Duration::from_secs(60));
    assert!(err.contains("SAMBL-REMOTE exit 137"), "{err}");
    assert!(host.ticks_stopped("t5"));

    // `reap`: every group of the daemon's journal instance, none other.
    let first = RunnerRun::start(&target, &unit(6), &ticking("t6"), "0", "0");
    let second = RunnerRun::start(&target, &unit(7), &ticking("t7"), "0", "0");
    let other = RunnerRun::start(&target, "sambl-other-check-8-0", &ticking("t8"), "0", "0");
    started(&unit(6), "t6");
    started(&unit(7), "t7");
    started("sambl-other-check-8-0", "t8");
    runner_call(&target, "reap", &[("instance", &target.instance)]);
    for run in [first, second] {
        let (_, err) = run.ended("reap", Duration::from_secs(60));
        assert!(err.contains("SAMBL-REMOTE exit 137"), "{err}");
    }
    assert!(host.ticks_stopped("t6") && host.ticks_stopped("t7"));
    assert!(
        !host.ticks_stopped("t8"),
        "reap killed another instance's group"
    );
    runner_call(&target, "kill", &[("unit", "sambl-other-check-8-0")]);
    other.ended("kill after reap", Duration::from_secs(60));
    assert!(host.pgid_files().is_empty(), "{:?}", host.pgid_files());
    assert_eq!(host.systemctl_log(), "");
}

#[test]
fn a_check_on_a_mac_streams_output_and_exit_code_and_its_soft_memory_cap_kills_the_group() {
    let host = FakeHost::mac("mac-check");
    let dir = Dir::new("remote-mac");
    let (mut daemon, run, _repo) = remote_plan(&dir, &host);
    let (attempt, agent) = worker_attempt(&mut daemon, &run);

    let failing = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo hello-from-mac; sh -c 'echo from-its-child'; uname -s; exit 3"],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&failing);
    assert_eq!(failing.status, CheckState::Fail, "{log}");
    assert_eq!(
        failing.results[0].host.as_deref(),
        Some(host.destination().as_str())
    );
    assert_eq!(
        failing.results[0].detail.as_deref(),
        Some(format!("exited with code 3 on {}", host.destination()).as_str()),
        "{log}"
    );
    for line in ["hello-from-mac", "from-its-child", "Darwin"] {
        assert!(log.lines().any(|l| l.trim() == line), "{line} not in {log}");
    }
    assert_eq!(failing.memory_limit_hit, None);
    // Long enough for the guard's first sample: each fake ps walks every
    // process, and in a loaded full suite a 2 s command ended before it.
    let passing = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo fine; sleep 10"],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&passing);
    assert_eq!(passing.status, CheckState::Pass, "{log}");
    // Its peak RSS (the fake ps: 1000 KiB a process) is in the log.
    assert!(
        log.lines().any(|l| l.starts_with("# remote: peak memory ")
            && l.contains(" of 2.0 GiB cap on ")
            && l.ends_with("(the RSS of its process group, sampled each second)")),
        "{log}"
    );

    // <base>/env.sh (the Mac's /etc/environment) reaches the command; its
    // output and unset variables do no harm; one that does not parse is
    // left out with a line in the log.
    let env_sh = host.path().join("srv").join("env.sh");
    std::fs::write(
        &env_sh,
        "echo env-sh-noise\nHOST_NODE=\"node24$UNSET_IN_ENV\"; export HOST_NODE\nunit=clobbered\n",
    )
    .unwrap();
    let with_env = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo \"node=$HOST_NODE\""],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&with_env);
    assert_eq!(with_env.status, CheckState::Pass, "{log}");
    assert!(log.lines().any(|l| l.trim() == "node=node24"), "{log}");
    assert!(!log.contains("env-sh-noise"), "{log}");
    std::fs::write(&env_sh, "HOST_NODE=broken; if then\n").unwrap();
    let broken = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo \"node=${HOST_NODE:-none}\""],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&broken);
    assert_eq!(broken.status, CheckState::Pass, "{log}");
    assert!(log.lines().any(|l| l.trim() == "node=none"), "{log}");
    assert!(
        log.contains("env.sh does not parse (sh -n): not used"),
        "{log}"
    );
    std::fs::remove_file(&env_sh).unwrap();

    // 1.5 GB per process (the fake ps) against the 2 GiB cap: the group of
    // the command's shells and its sleep is over it at the first sample.
    host.mark("rss-kb", "1500000");
    let capped = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &["echo before-the-cap; sleep 60"],
        None,
        CheckWhere::Auto,
    );
    let log = log_of(&capped);
    assert_eq!(capped.status, CheckState::Fail, "{log}");
    assert_eq!(
        capped.results[0].detail.as_deref(),
        Some(
            format!(
                "was killed at its soft memory cap on {}",
                host.destination()
            )
            .as_str()
        ),
        "{log}"
    );
    let hit = capped
        .memory_limit_hit
        .clone()
        .expect("the hit is recorded");
    assert!(
        hit.contains("were killed at the 2.0 GiB memory cap on")
            && hit
                .contains("the soft macOS cap: the RSS of its process group, sampled each second"),
        "{hit}"
    );
    std::fs::remove_file(host.path().join("rss-kb")).unwrap();

    // A cancel goes out as `kill <unit>`; the command's child dies.
    daemon.serving = true;
    let running = start_at(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        &[&ticking("cancel-ticks")],
        None,
        CheckWhere::Auto,
    );
    settle_long(&mut daemon, "the remote command to start", |_| {
        host.ticks("cancel-ticks") > 0
    });
    daemon.cancel_check(&running.id, None).unwrap();
    settle_long(&mut daemon, "the cancel", |daemon| {
        check_of(daemon, &running.id).status.finished()
    });
    assert_eq!(check_of(&daemon, &running.id).status, CheckState::Cancelled);
    let calls = std::fs::read_to_string(host.path().join("ssh-calls.log")).unwrap();
    assert!(calls.lines().any(|line| line.ends_with(" kill")), "{calls}");
    assert!(host.ticks_stopped("cancel-ticks"));
    assert_eq!(host.systemctl_log(), "");
}
