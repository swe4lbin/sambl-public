//! Follow-ups of the 2026-12-05 reboot (plan run-411612): a worker Windows
//! ends at shutdown queues its stage for a new attempt after the restart,
//! a stage queued again by `plan update --status queued` starts, a Git
//! root clears a stale `no-repos` item, and the build stamp follows a
//! packed branch. No agent is launched: free space reads as nearly none,
//! so a dispatch stops at its checkout ("Waiting for disk space").

use crate::tests::{git_in, plan_on, test_repo};
use crate::*;
use sambl_natives::scratch::TempGuard;

/// A daemon whose worktrees go under `root` with no free space: local
/// dispatches wait for disk space instead of launching a worker.
fn daemon(root: &TempGuard) -> Daemon {
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(root.to_path_buf());
    daemon.set_free_space_probe(|_| Some(1 << 20));
    daemon
}

fn set_start_policy(daemon: &mut Daemon, run_id: &RunId, start_policy: StartPolicy) {
    let settings = daemon.run_by_id(run_id).unwrap().settings;
    daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: PlanSettings {
                start_policy,
                ..settings
            },
        })
        .unwrap();
}

fn add_stage(daemon: &mut Daemon, run_id: &RunId) -> StageId {
    daemon
        .execute(Command::PlanAddStage {
            run_id: run_id.clone(),
            stage_kind: StageKind::Implementor,
            title: "work".into(),
            spec: "do it".into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
            by: None,
        })
        .unwrap();
    let run = daemon.run_by_id(run_id).unwrap();
    run.pipeline.stages.last().unwrap().clone()
}

fn attempts_of(daemon: &Daemon, run_id: &RunId, stage: &StageId) -> Vec<StageAttempt> {
    daemon
        .journal
        .attempts()
        .unwrap()
        .into_iter()
        .filter(|attempt| attempt.run_id == *run_id && attempt.stage_id == *stage)
        .collect()
}

fn set_stage_status(daemon: &mut Daemon, run_id: &RunId, stage: &StageId, status: StageStatus) {
    daemon
        .journal
        .append(&Event::StageUpdated {
            run_id: run_id.clone(),
            stage_id: stage.clone(),
            status,
            progress: 0.5,
            done_items: 0,
            total_items: 0,
        })
        .unwrap();
}

fn stage_status(daemon: &Daemon, run_id: &RunId, stage: &StageId) -> StageStatus {
    daemon.stage_for_run(run_id, stage).unwrap().status
}

/// 2026-12-05: Windows ended a worker at shutdown (exit 0x40010004). Its
/// stage was queued and dispatched at once, the checkout failed as Git was
/// being killed, and that failed the stage for good. Now the stage waits,
/// queued, for the restart, which starts a new attempt; the ended attempt
/// uses up no retry.
#[cfg(windows)]
#[test]
fn a_worker_ended_by_windows_shutdown_is_requeued_for_a_new_attempt_after_the_restart() {
    let root = TempGuard::new("reboot-shutdown");
    let mut daemon = daemon(&root);
    let (repo, _) = test_repo("reboot-shutdown");
    let run_id = plan_on(&mut daemon, &repo, "shutdown", WorktreePolicy::Isolated);
    let stage = add_stage(&mut daemon, &run_id);
    set_stage_status(&mut daemon, &run_id, &stage, StageStatus::Running);
    let attempt_id = "attempt-reboot-shutdown".to_string();
    daemon
        .journal
        .append(&Event::AttemptCreated {
            attempt: StageAttempt {
                briefed_knowledge: Vec::new(),
                start_commits: Vec::new(),
                cloud: None,
                handover: None,
                brief_sections: None,
                id: attempt_id.clone(),
                run_id: run_id.clone(),
                stage_id: stage.clone(),
                number: 1,
                status: AttemptStatus::Created,
                agent_id: None,
                started_at: None,
                finished_at: None,
                heartbeat_at: None,
                stalled_since: None,
                exit_reason: None,
                worktree: None,
                setup: Vec::new(),
                test_level: None,
            },
        })
        .unwrap();
    // The worker: a process that outlives its launch grace, then ends with
    // the code Windows gives console processes at shutdown.
    let args = vec![
        "/c".to_string(),
        format!("ping -n 3 127.0.0.1 >nul & exit {SHUTDOWN_EXIT_CODE}"),
    ];
    daemon
        .spawn_session(
            run_id.clone(),
            PaneId(format!("pane-{attempt_id}")),
            "worker".into(),
            AgentProfile {
                name: "worker".into(),
                binary: "cmd.exe".into(),
                args: args.clone(),
                profile: String::new(),
                native_session: None,
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                claude_account: None,
                claude_fork_from: None,
            },
            "cmd.exe".into(),
            args,
            String::new(),
            80,
            24,
            false,
            Some(attempt_id.clone()),
        )
        .unwrap();
    // Started automatically, as the plans that rebooted were.
    set_start_policy(&mut daemon, &run_id, StartPolicy::Auto);
    let attempt = |daemon: &Daemon| daemon.journal.attempt(&attempt_id).unwrap().unwrap();
    let started = std::time::Instant::now();
    while matches!(
        attempt(&daemon).status,
        AttemptStatus::Created | AttemptStatus::Running
    ) {
        assert!(started.elapsed() < std::time::Duration::from_secs(15));
        daemon.poll_exits().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let ended = attempt(&daemon);
    assert_eq!(ended.status, AttemptStatus::Failed);
    let reason = ended.exit_reason.clone().unwrap_or_default();
    assert!(reason.starts_with(SHUTDOWN_REASON_PREFIX), "{reason}");
    assert!(reason.contains(&SHUTDOWN_EXIT_CODE.to_string()), "{reason}");
    assert_eq!(stage_status(&daemon, &run_id, &stage), StageStatus::Queued);
    assert_eq!(
        attempts_of(&daemon, &run_id, &stage).len(),
        1,
        "nothing is dispatched while Windows shuts down"
    );

    // The restart dispatches every plan's queued stages.
    daemon.reconcile_all_runnable_stages().unwrap();
    let attempts = attempts_of(&daemon, &run_id, &stage);
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    let next = attempts.iter().find(|a| a.id != attempt_id).unwrap();
    assert_eq!(next.number, 2);
    assert_eq!(next.status, AttemptStatus::Created);
    assert!(
        next.exit_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("Waiting for disk space")),
        "{next:?}"
    );
    assert_eq!(
        Daemon::counted_attempts(&daemon.journal.attempts().unwrap(), next),
        1,
        "the attempt Windows ended uses up no retry"
    );
    let _ = std::fs::remove_dir_all(repo);
}

/// `plan update --status queued` on a failed stage starts it like `running`
/// does, within the plan's start policy.
#[test]
fn a_failed_stage_queued_again_starts_within_the_start_policy() {
    let root = TempGuard::new("reboot-queued");
    let mut daemon = daemon(&root);
    let (repo, _) = test_repo("reboot-queued");
    let queue = |daemon: &mut Daemon, run_id: &RunId, stage: &StageId| {
        daemon
            .execute(Command::PlanUpdateStage {
                run_id: run_id.clone(),
                stage_id: stage.clone(),
                status: StageStatus::Queued,
                progress: 0.5,
                done_items: 0,
                total_items: 0,
            })
            .unwrap();
    };

    let run_id = plan_on(&mut daemon, &repo, "auto", WorktreePolicy::Isolated);
    let stage = add_stage(&mut daemon, &run_id);
    set_stage_status(&mut daemon, &run_id, &stage, StageStatus::Failed);
    set_start_policy(&mut daemon, &run_id, StartPolicy::Auto);
    assert!(attempts_of(&daemon, &run_id, &stage).is_empty());
    queue(&mut daemon, &run_id, &stage);
    let attempts = attempts_of(&daemon, &run_id, &stage);
    assert_eq!(attempts.len(), 1, "queued starts the stage: {attempts:?}");
    assert_eq!(attempts[0].status, AttemptStatus::Created);
    assert!(
        attempts[0]
            .exit_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("Waiting for disk space")),
        "{attempts:?}"
    );

    // A manual plan only queues it.
    let manual = plan_on(&mut daemon, &repo, "manual", WorktreePolicy::Isolated);
    let stage = add_stage(&mut daemon, &manual);
    set_stage_status(&mut daemon, &manual, &stage, StageStatus::Failed);
    queue(&mut daemon, &manual, &stage);
    assert_eq!(stage_status(&daemon, &manual, &stage), StageStatus::Queued);
    assert!(attempts_of(&daemon, &manual, &stage).is_empty());
    let _ = std::fs::remove_dir_all(repo);
}

/// A scan that found nothing while Git could not answer raised `no-repos`
/// for a root that is a repo itself; the next look clears it.
#[test]
fn a_git_root_clears_a_stale_no_repos_item() {
    let root = TempGuard::new("reboot-no-repos");
    let mut daemon = Daemon::in_memory().unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    let run_id = plan_on(&mut daemon, &root, "no-repos", WorktreePolicy::Isolated);
    let items = |daemon: &Daemon| {
        daemon
            .journal
            .attention()
            .unwrap()
            .into_iter()
            .filter(|item| item.id == no_repos_attention_id(&run_id))
            .count()
    };
    daemon.refresh_workspace_repos(&run_id).unwrap();
    assert_eq!(items(&daemon), 1);
    git_in(&root, &["init", "-q", "-b", "main"]);
    daemon.refresh_workspace_repos(&run_id).unwrap();
    assert_eq!(items(&daemon), 0, "the root is a repo: the item is stale");
}

/// What Cargo compares for a watched path: a file's length and time, or
/// the newest time and count of the files below a folder.
fn fingerprint(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_dir() {
        return Some((meta.len(), meta.modified().ok()?));
    }
    let mut newest = meta.modified().ok()?;
    let mut count = 0;
    let mut dirs = vec![path.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let meta = entry.metadata().ok()?;
            count += 1;
            newest = newest.max(meta.modified().ok()?);
            if meta.is_dir() {
                dirs.push(entry.path());
            }
        }
    }
    Some((count, newest))
}

/// 942272fa built with commit=fe4e0967e637: main was packed at the build
/// before, so no watched file moved when a land wrote its loose ref. Every
/// commit on the branch must now change a watched path, packed or not,
/// with or without a reflog.
#[test]
fn the_build_stamp_reruns_when_a_packed_branch_moves() {
    for reflog in [true, false] {
        let repo = TempGuard::new("reboot-stamp");
        git_in(&repo, &["init", "-q", "-b", "main"]);
        if !reflog {
            git_in(&repo, &["config", "core.logAllRefUpdates", "false"]);
        }
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        git_in(&repo, &["add", "a.txt"]);
        git_in(&repo, &["commit", "-q", "-m", "a"]);
        git_in(&repo, &["pack-refs", "--all"]);
        let git_dir = repo.join(".git");
        assert!(!git_dir.join("refs/heads/main").exists(), "packed");
        let paths = crate::build_stamp::watched_paths(&git_dir, &git_dir, Some("refs/heads/main"));
        let before: Vec<_> = paths.iter().map(|path| fingerprint(path)).collect();
        assert!(before.iter().all(Option::is_some), "{paths:?}");
        // What the stamp watched before: neither moves with the branch.
        let head = fingerprint(&git_dir.join("HEAD"));
        let packed = fingerprint(&git_dir.join("packed-refs"));

        std::fs::write(repo.join("b.txt"), "b").unwrap();
        git_in(&repo, &["add", "b.txt"]);
        git_in(&repo, &["commit", "-q", "-m", "b"]);
        assert_eq!(fingerprint(&git_dir.join("HEAD")), head);
        assert_eq!(fingerprint(&git_dir.join("packed-refs")), packed);
        let after: Vec<_> = paths.iter().map(|path| fingerprint(path)).collect();
        assert_ne!(after, before, "reflog {reflog}: {paths:?}");
    }
}
