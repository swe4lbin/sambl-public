//! Checks (`checks`): commands the daemon runs itself. Fake commands only
//! (`echo`, `exit`, `ping`/`sleep`, the fake agent's `--alloc-mb`); a check
//! runs inline in these daemons (not serving) unless a test serves it. The
//! only agent ever started is the fake `omp` of test mode, for a failed
//! Verify plan stage.

use crate::*;
use std::time::{Duration, Instant};

#[cfg(windows)]
pub(crate) const FAIL: &str = "echo about-to-fail& exit /b 5";
#[cfg(not(windows))]
pub(crate) const FAIL: &str = "echo about-to-fail; exit 5";
#[cfg(windows)]
pub(crate) const SLOW: &str = "ping -n 30 127.0.0.1 >nul";
#[cfg(not(windows))]
pub(crate) const SLOW: &str = "sleep 30";
/// A command that runs until it is cancelled: longer than any test waits
/// (`SLOW` could finish while a loaded machine ran other checks).
#[cfg(windows)]
pub(crate) const UNTIL_CANCELLED: &str = "ping -n 900 127.0.0.1 >nul";
#[cfg(not(windows))]
pub(crate) const UNTIL_CANCELLED: &str = "sleep 900";

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A temp folder of its own, removed when dropped.
pub(crate) struct Dir(pub(crate) sambl_natives::scratch::TempGuard);

impl Dir {
    pub(crate) fn new(tag: &str) -> Self {
        Self(sambl_natives::scratch::TempGuard::unique(&format!(
            "checks-{tag}"
        )))
    }
}

/// A Git repo at `<dir>/repo` on `main` with one commit.
pub(crate) fn repo_in(dir: &Path) -> PathBuf {
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "checks@example.invalid"]);
    git(&repo, &["config", "user.name", "checks"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("readme.md"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    repo
}

pub(crate) fn commit(dir: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// A manual plan on `root` with the plan testing layer `testing`.
pub(crate) fn plan(daemon: &mut Daemon, root: &Path, testing: TestingSettings) -> Run {
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: "checks".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = daemon.journal.runs().unwrap().pop().unwrap();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                worktree_policy: WorktreePolicy::Isolated,
                start_policy: StartPolicy::Manual,
                testing,
                ..PlanSettings::default()
            },
        })
        .unwrap();
    daemon.run_by_id(&run.id).unwrap()
}

pub(crate) fn write_commands(daemon: &mut Daemon, run: &Run, commands: TestCommands) {
    daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: workspace_key(&run.root, &run.id),
            entry_id: None,
            section: KnowledgeSection::TestCommands,
            title: String::new(),
            body: String::new(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: Some(commands),
            retire: false,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
}

pub(crate) fn add_stage(daemon: &mut Daemon, run: &Run, title: &str) -> StageId {
    daemon
        .execute(Command::PlanAddStage {
            run_id: run.id.clone(),
            stage_kind: StageKind::Implementor,
            title: title.into(),
            spec: "work".into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })
        .unwrap();
    daemon
        .journal
        .stages_of_run(&run.id)
        .unwrap()
        .into_iter()
        .find(|stage| stage.title == title)
        .unwrap()
        .id
}

pub(crate) fn set_status(
    daemon: &mut Daemon,
    run_id: &RunId,
    stage_id: &StageId,
    status: StageStatus,
) {
    daemon
        .execute(Command::PlanUpdateStage {
            run_id: run_id.clone(),
            stage_id: stage_id.clone(),
            status,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        })
        .unwrap();
}

pub(crate) fn pipeline(daemon: &Daemon, run_id: &RunId) -> Vec<Stage> {
    let run = daemon.journal.run(run_id).unwrap().unwrap();
    run.pipeline
        .stages
        .iter()
        .map(|id| daemon.journal.stage(run_id, id).unwrap().unwrap())
        .collect()
}

pub(crate) fn checks(daemon: &Daemon) -> Vec<Check> {
    daemon.journal.checks().unwrap()
}

pub(crate) fn messages(daemon: &Daemon, kind: &str) -> Vec<OrchestrationMessage> {
    daemon
        .snapshot()
        .unwrap()
        .messages
        .into_iter()
        .filter(|message| message.message_type == kind)
        .collect()
}

/// An attempt of a new stage bound to agent `agent-w` with no process
/// (started the way dispatch records it), running in the plan root.
pub(crate) fn worker_attempt(daemon: &mut Daemon, run: &Run) -> (String, AgentId) {
    let stage_id = add_stage(daemon, run, "worker stage");
    daemon.ensure_attempt(&run.id, &stage_id, None).unwrap();
    let attempt = daemon.active_attempt(&run.id, &stage_id).unwrap().unwrap();
    let agent = AgentId("agent-w".into());
    daemon
        .journal
        .append(&Event::AttemptStarted {
            attempt_id: attempt.id.clone(),
            agent_id: Some(agent.clone()),
            started_at: "1".into(),
            test_level: None,
        })
        .unwrap();
    (attempt.id, agent)
}

pub(crate) fn start(
    daemon: &mut Daemon,
    run: &Run,
    attempt: &str,
    agent: &AgentId,
    level: Option<TestLevel>,
    commands: &[&str],
    timeout_secs: Option<u64>,
) -> Result<Check, DaemonError> {
    let (id, _, _) = daemon.start_attempt_check(
        &run.id,
        attempt,
        agent,
        level,
        false,
        commands.iter().map(|command| command.to_string()).collect(),
        timeout_secs,
        CheckWhere::Auto,
        CommandLimits::default(),
        false,
    )?;
    Ok(daemon.journal.check(&id).unwrap().unwrap())
}

pub(crate) fn log_of(check: &Check) -> String {
    std::fs::read_to_string(&check.log_path).unwrap()
}

#[test]
fn a_check_runs_its_commands_in_order_and_records_pass_fail_and_timeout() {
    let dir = Dir::new("attempt");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);

    let pass = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &["echo first-ok", "echo second-ok"],
        None,
    )
    .unwrap();
    assert_eq!(pass.status, CheckState::Pass, "{pass:?}");
    assert_eq!(pass.purpose, CheckPurpose::Attempt);
    assert_eq!(pass.attempt_id.as_deref(), Some(attempt.as_str()));
    assert_eq!(pass.started_by, "agent-w");
    assert_eq!(pass.results.len(), 2);
    assert!(pass.results.iter().all(|r| r.status == CheckState::Pass));
    // The change-only budget times the over-budget multiple: 15 x 3 min.
    assert_eq!(pass.timeout_secs, 45 * 60);
    let log = log_of(&pass);
    assert!(
        log.find("first-ok").unwrap() < log.find("second-ok").unwrap(),
        "{log}"
    );
    assert!(
        pass.log_path.contains("sambl-check-logs"),
        "{}",
        pass.log_path
    );

    // A failure stops the rest and names the command.
    let fail = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &["echo before", FAIL, "echo never-runs"],
        None,
    )
    .unwrap();
    assert_eq!(fail.status, CheckState::Fail);
    assert_eq!(fail.failing_command.as_deref(), Some(FAIL));
    assert_eq!(fail.results.len(), 2);
    assert_eq!(
        fail.results[1].detail.as_deref(),
        Some("exited with code 5")
    );
    let last = fail.last_lines.clone().unwrap();
    assert!(last.contains("about-to-fail"), "{last}");
    assert!(!log_of(&fail).contains("never-runs"));
    assert!(checks::summary_line(&fail).contains("exited with code 5"));

    // Past its time limit the command's tree is killed.
    let began = Instant::now();
    let slow = start(&mut daemon, &run, &attempt, &agent, None, &[SLOW], Some(1)).unwrap();
    assert_eq!(slow.status, CheckState::Timeout, "{slow:?}");
    assert_eq!(slow.timeout_secs, 1);
    assert!(began.elapsed() < Duration::from_secs(20));
    assert!(slow.results[0]
        .detail
        .as_deref()
        .unwrap()
        .starts_with("timed out after 1 s"));

    // The journal has both events; the snapshot carries the checks.
    let finished = daemon
        .journal
        .read_after(0, 100_000)
        .unwrap()
        .into_iter()
        .filter(|event| matches!(event.event, Event::CheckFinished { .. }))
        .count();
    assert_eq!(finished, 3);
    assert_eq!(daemon.snapshot().unwrap().checks.len(), 3);

    // Status and log read back.
    let status = daemon.check_status(Some(&fail.id), None, None).unwrap();
    assert_eq!(status["check"]["status"], "fail");
    assert!(status["progress"].is_null());
    let latest = daemon.check_status(None, Some(&attempt), None).unwrap();
    assert_eq!(latest["check"]["id"], slow.id.as_str());
    let tail = daemon.check_log(&fail.id, None, Some(64)).unwrap();
    assert!(tail["text"].as_str().unwrap().len() <= 64);
    assert_eq!(tail["end"], tail["size"]);
    let head = daemon.check_log(&fail.id, Some(0), None).unwrap();
    assert!(head["text"].as_str().unwrap().contains("about-to-fail"));

    // Only the attempt's own agent may start one; commands are one line.
    let stranger = AgentId("agent-x".into());
    assert!(start(
        &mut daemon,
        &run,
        &attempt,
        &stranger,
        None,
        &["echo x"],
        None
    )
    .is_err());
    let refused = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &["echo a\necho b"],
        None,
    );
    assert!(matches!(refused, Err(DaemonError::Rejected(m)) if m.contains("one line")));
}

#[test]
fn level_checks_run_the_workspace_test_commands() {
    let dir = Dir::new("level");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);

    let none = start(&mut daemon, &run, &attempt, &agent, None, &[], None);
    assert!(
        matches!(&none, Err(DaemonError::Rejected(m)) if m.contains("no test commands at level change-only")),
        "{none:?}"
    );

    write_commands(
        &mut daemon,
        &run,
        TestCommands {
            change_only: vec!["echo lint-ok".into()],
            affected: vec!["echo suite-ok".into()],
            full: vec!["echo all-ok".into()],
            ..TestCommands::default()
        },
    );
    let affected = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        Some(TestLevel::Affected),
        &[],
        None,
    )
    .unwrap();
    let commands: Vec<&str> = affected
        .commands
        .iter()
        .map(|step| step.command.as_str())
        .collect();
    assert_eq!(commands, ["echo lint-ok", "echo suite-ok"]);
    assert_eq!(affected.level, Some(TestLevel::Affected));
    assert_eq!(affected.timeout_secs, 30 * 3 * 60);
    assert_eq!(affected.status, CheckState::Pass);

    // A placeholder only the worker can fill in: it must pass them.
    write_commands(
        &mut daemon,
        &run,
        TestCommands {
            change_only: vec!["cargo test {test_filter}".into()],
            ..TestCommands::default()
        },
    );
    let refused = start(&mut daemon, &run, &attempt, &agent, None, &[], None);
    assert!(
        matches!(&refused, Err(DaemonError::Rejected(m)) if m.contains("{test_filter}") && m.contains("--commands")),
        "{refused:?}"
    );
    let given = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &["cargo test {test_filter}"],
        None,
    );
    assert!(matches!(given, Err(DaemonError::Rejected(m)) if m.contains("fill it in")));
}

#[cfg(windows)]
#[test]
fn a_command_past_the_memory_cap_fails_the_check_with_the_hit() {
    let dir = Dir::new("memory");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                memory_limit_mb: Some(256),
                ..run.settings.clone()
            },
        })
        .unwrap();
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let hog = format!(
        "\"{}\" --alloc-mb 512",
        sambl_test_fakes::fake_agent("omp").display()
    );
    let check = start(&mut daemon, &run, &attempt, &agent, None, &[&hog], None).unwrap();
    assert_eq!(check.status, CheckState::Fail, "{check:?}");
    assert_eq!(check.memory_limit, 256 << 20);
    assert!(log_of(&check).contains("sambl fake alloc: refused after"));
    let hit = check.memory_limit_hit.clone().expect("the hit is recorded");
    assert!(hit.contains("256 MiB") && hit.contains("omp.exe"), "{hit}");
    assert!(checks::report(&check).contains("Memory: "));
    // A check's hit is its own: no pane attention item.
    assert!(daemon
        .attention()
        .unwrap()
        .iter()
        .all(|item| item.kind.as_deref() != Some(ATTENTION_MEMORY_LIMIT)));
}

#[test]
fn a_restart_interrupts_running_checks_and_requeues_the_verify_stage() {
    let dir = Dir::new("restart");
    let path = dir.0.join("journal.db");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&path).unwrap();
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);

    // A real command on a thread, as when serving.
    daemon.serving = true;
    let (id, attached, _) = daemon
        .start_attempt_check(
            &run.id,
            &attempt,
            &agent,
            None,
            false,
            vec![SLOW.into()],
            None,
            CheckWhere::Auto,
            CommandLimits::default(),
            false,
        )
        .unwrap();
    assert!(!attached);
    // The same commands again attach to it; others are refused meanwhile.
    let (again, attached, _) = daemon
        .start_attempt_check(
            &run.id,
            &attempt,
            &agent,
            None,
            false,
            vec![SLOW.into()],
            None,
            CheckWhere::Auto,
            CommandLimits::default(),
            false,
        )
        .unwrap();
    assert!(attached);
    assert_eq!(again, id);
    let other = daemon.start_attempt_check(
        &run.id,
        &attempt,
        &agent,
        None,
        false,
        vec!["echo other".into()],
        None,
        CheckWhere::Auto,
        CommandLimits::default(),
        false,
    );
    assert!(matches!(other, Err(DaemonError::Rejected(m)) if m.contains("still running")));
    let status = daemon.check_status(Some(&id), None, None).unwrap();
    assert_eq!(status["progress"]["steps"], 1);
    assert_eq!(status["progress"]["command"], SLOW);
    assert!(daemon.checks.busy_agent("agent-w"));

    // A Verify plan stage whose checks were running, as journaled.
    let verify = StageId("stage-verify".into());
    daemon
        .journal
        .append(&Event::StageAdded {
            run_id: run.id.clone(),
            stage: Stage {
                id: verify.clone(),
                kind: StageKind::Verify,
                title: VERIFY_STAGE_TITLE.into(),
                spec: String::new(),
                status: StageStatus::Running,
                progress: 0.0,
                done_items: 0,
                total_items: 0,
                owner: None,
                gate: false,
                proposed_by: ProposedBy::Human,
                accepted: true,
                auto_accepted: false,
                parallel_group: None,
                repos: Vec::new(),
                test_level: None,
                test_level_reason: String::new(),
                test_level_set_by: None,
                risk_accepted: None,
                auto_added: true,
                runs_on: None,
                cloud_primary: None,
                local_reason: None,
            },
            after: None,
        })
        .unwrap();
    let mut final_check = daemon.journal.check(&id).unwrap().unwrap();
    final_check.id = "check-final".into();
    final_check.purpose = CheckPurpose::FinalVerification;
    final_check.stage_id = Some(verify.clone());
    final_check.attempt_id = None;
    daemon
        .journal
        .append(&Event::CheckStarted { check: final_check })
        .unwrap();
    drop(daemon);

    let daemon = Daemon::open(&path).unwrap();
    let interrupted = daemon.journal.check(&id).unwrap().unwrap();
    assert_eq!(interrupted.status, CheckState::Interrupted);
    assert!(interrupted.finished_at.is_some());
    // Its log and last lines say why it ends there (check-394486's log
    // stopped mid-command).
    let log = log_of(&interrupted);
    assert!(
        log.contains("# interrupted: the daemon running this check stopped")
            && log.contains(&format!("sambl check rerun --check {id}")),
        "{log}"
    );
    assert!(
        interrupted
            .last_lines
            .as_deref()
            .is_some_and(|lines| lines.contains("# interrupted:")),
        "{interrupted:?}"
    );
    assert_eq!(
        daemon.journal.check("check-final").unwrap().unwrap().status,
        CheckState::Interrupted
    );
    // Queued again, so it runs again (this plan is manual: it waits).
    assert_eq!(
        daemon
            .journal
            .stage(&run.id, &verify)
            .unwrap()
            .unwrap()
            .status,
        StageStatus::Queued
    );
    drop(daemon);
}

#[test]
fn a_restart_reruns_the_verify_stage_without_holding_up_serving() {
    let dir = Dir::new("restart-serving");
    let path = dir.0.join("journal.db");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::open(&path).unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    write_commands(
        &mut daemon,
        &run,
        TestCommands {
            full: vec![SLOW.into()],
            ..TestCommands::default()
        },
    );
    let work = add_stage(&mut daemon, &run, "work");
    let plan_branch = daemon.ensure_plan_branch(&run.id, None).unwrap().unwrap();
    commit(
        Path::new(&plan_branch.worktree),
        "work.txt",
        "work\n",
        "plan work",
    );
    // The slow checks of an automatic plan are running when the daemon goes.
    daemon.serving = true;
    set_status(&mut daemon, &run.id, &work, StageStatus::Skipped);
    let verify = pipeline(&daemon, &run.id)
        .into_iter()
        .find(Daemon::is_auto_verify)
        .unwrap();
    set_status(&mut daemon, &run.id, &verify.id, StageStatus::Running);
    let first = daemon
        .running_final_check(&run.id)
        .unwrap()
        .expect("running");
    let run = daemon.run_by_id(&run.id).unwrap();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Auto,
                ..run.settings
            },
        })
        .unwrap();
    daemon
        .execute(Command::CheckCancel {
            check_id: first.id.clone(),
            by: None,
        })
        .unwrap();
    // The journal still says running: the cancel never landed.
    drop(daemon);

    // Reopened to serve, the re-queued stage starts its checks again on a
    // thread: opening must not wait out the slow command.
    let opened = Instant::now();
    let mut daemon = Daemon::open_serving(&path, "http://127.0.0.1:1").unwrap();
    assert!(
        opened.elapsed() < Duration::from_secs(15),
        "open waited {:?} for the checks",
        opened.elapsed()
    );
    assert_eq!(
        daemon.journal.check(&first.id).unwrap().unwrap().status,
        CheckState::Interrupted
    );
    let again = daemon
        .running_final_check(&run.id)
        .unwrap()
        .expect("the checks run again");
    assert_ne!(again.id, first.id);
    daemon
        .execute(Command::CheckCancel {
            check_id: again.id.clone(),
            by: None,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while daemon.journal.check(&again.id).unwrap().unwrap().status == CheckState::Running {
        assert!(Instant::now() < deadline, "the cancel did not land");
        daemon.poll_exits().unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(daemon);
}

/// A Git plan with the plan branch created and one commit on it, plus
/// test commands whose full list is `full`; its work stage is skipped.
pub(crate) struct VerifyFixture {
    pub(crate) dir: Dir,
    pub(crate) repo: PathBuf,
    pub(crate) daemon: Daemon,
    pub(crate) run: Run,
    pub(crate) work: StageId,
}

impl VerifyFixture {
    pub(crate) fn new(tag: &str, full: &str, testing: TestingSettings) -> Self {
        let dir = Dir::new(tag);
        let repo = repo_in(&dir.0);
        let mut daemon = Daemon::in_memory().unwrap();
        daemon.set_worktree_root(dir.0.join("worktrees"));
        let run = plan(&mut daemon, &repo, testing);
        write_commands(
            &mut daemon,
            &run,
            TestCommands {
                change_only: vec!["echo lint-ok".into()],
                full: vec![full.into()],
                e2e: vec!["echo e2e-ok".into()],
                ..TestCommands::default()
            },
        );
        let work = add_stage(&mut daemon, &run, "work");
        let plan = daemon.ensure_plan_branch(&run.id, None).unwrap().unwrap();
        commit(Path::new(&plan.worktree), "work.txt", "work\n", "plan work");
        let run = daemon.run_by_id(&run.id).unwrap();
        Self {
            dir,
            repo,
            daemon,
            run,
            work,
        }
    }

    pub(crate) fn verify_stage(&self) -> Stage {
        pipeline(&self.daemon, &self.run.id)
            .into_iter()
            .find(Daemon::is_auto_verify)
            .expect("the Verify plan stage")
    }

    /// Finish the work stage and start the verify stage by hand.
    pub(crate) fn run_verify(&mut self) -> Stage {
        let run_id = self.run.id.clone();
        let work = self.work.clone();
        set_status(&mut self.daemon, &run_id, &work, StageStatus::Skipped);
        let verify = self.verify_stage();
        set_status(&mut self.daemon, &run_id, &verify.id, StageStatus::Running);
        self.daemon
            .journal
            .stage(&run_id, &verify.id)
            .unwrap()
            .unwrap()
    }

    pub(crate) fn finish(mut self) {
        for agent in self.daemon.snapshot().unwrap().agents {
            let _ = self
                .daemon
                .execute(Command::AgentKill { agent_id: agent.id });
        }
        drop(self.daemon);
        drop(self.dir);
    }
}

#[test]
fn the_verify_stage_is_added_last_and_passes_without_an_agent() {
    let mut f = VerifyFixture::new("verify-pass", "echo suites-ok", TestingSettings::default());
    let run_id = f.run.id.clone();
    let verify = f.verify_stage();
    assert_eq!(verify.title, VERIFY_STAGE_TITLE);
    assert_eq!(verify.kind, StageKind::Verify);
    assert!(verify.auto_added && verify.accepted);
    assert!(verify.spec.contains("full-suites-e2e"), "{}", verify.spec);
    // A stage added later goes before it: the verify stage stays last.
    let later = add_stage(&mut f.daemon, &f.run, "later");
    let order: Vec<StageId> = pipeline(&f.daemon, &run_id)
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(order, [f.work.clone(), later.clone(), verify.id.clone()]);
    set_status(&mut f.daemon, &run_id, &later, StageStatus::Skipped);

    // The base moved on meanwhile: the verification merges it first.
    commit(&f.repo, "base.txt", "base\n", "base work");
    let base_tip = git(&f.repo, &["rev-parse", "main"]);
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    assert_eq!(stage.progress, 1.0);
    let check = checks(&f.daemon).pop().unwrap();
    assert_eq!(check.purpose, CheckPurpose::FinalVerification);
    assert_eq!(check.status, CheckState::Pass, "{}", checks::report(&check));
    assert_eq!(check.stage_id.as_ref(), Some(&stage.id));
    assert_eq!(check.mode, Some(FinalVerificationMode::FullSuitesE2e));
    let kinds: Vec<(CheckStepKind, &str)> = check
        .commands
        .iter()
        .map(|step| (step.kind, step.command.as_str()))
        .collect();
    assert_eq!(kinds[0].0, CheckStepKind::Merge);
    assert!(kinds[0].1.contains(&base_tip), "{kinds:?}");
    assert_eq!(
        &kinds[1..],
        [
            (CheckStepKind::Test, "echo lint-ok"),
            (CheckStepKind::Test, "echo suites-ok"),
            (CheckStepKind::Test, "echo e2e-ok"),
        ]
    );
    // The plan branch now holds the base; the budget is the final one.
    let branch = f.daemon.run_by_id(&run_id).unwrap().branches[0]
        .plan_branch
        .clone();
    git(
        &f.repo,
        &["merge-base", "--is-ancestor", &base_tip, &branch],
    );
    assert_eq!(check.timeout_secs, 120 * 3 * 60);
    // No agent, no attempt; the orchestrator is told.
    assert!(f
        .daemon
        .journal
        .attempts()
        .unwrap()
        .iter()
        .all(|attempt| attempt.stage_id != stage.id));
    assert!(f.daemon.snapshot().unwrap().agents.is_empty());
    let passed = messages(&f.daemon, "verify_passed");
    assert_eq!(passed.len(), 1);
    assert!(
        passed[0].body.contains("with no agent"),
        "{}",
        passed[0].body
    );

    // Removed by the user with a reason, it is not added again.
    let dir = Dir::new("verify-removed");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    write_commands(
        &mut daemon,
        &run,
        TestCommands {
            full: vec!["echo ok".into()],
            ..TestCommands::default()
        },
    );
    add_stage(&mut daemon, &run, "one");
    let auto = pipeline(&daemon, &run.id)
        .into_iter()
        .find(Daemon::is_auto_verify)
        .unwrap();
    daemon
        .execute(Command::PlanRemoveStage {
            run_id: run.id.clone(),
            stage_id: auto.id,
            reason: Some("checked by hand".into()),
            by: None,
        })
        .unwrap();
    add_stage(&mut daemon, &run, "two");
    assert!(!pipeline(&daemon, &run.id)
        .iter()
        .any(Daemon::is_auto_verify));
    f.finish();
}

#[test]
fn plans_without_final_verification_before_landing_get_no_verify_stage() {
    let dir = Dir::new("verify-none");
    let mut daemon = Daemon::in_memory().unwrap();
    // No test commands: nothing Sambl could run itself.
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    add_stage(&mut daemon, &run, "one");
    assert!(!pipeline(&daemon, &run.id)
        .iter()
        .any(Daemon::is_auto_verify));
    // Test commands, but verification after landing, or none.
    for when in [
        FinalVerification {
            mode: Some(FinalVerificationMode::FullSuites),
            when: Some(FinalVerificationWhen::AfterLanding),
            scope: None,
        },
        FinalVerification {
            mode: Some(FinalVerificationMode::None),
            when: None,
            scope: None,
        },
    ] {
        let other = Dir::new(&format!("verify-none-{}", when.when.is_some()));
        let run = plan(
            &mut daemon,
            &other.0,
            TestingSettings {
                final_verification: when,
                ..TestingSettings::default()
            },
        );
        write_commands(
            &mut daemon,
            &run,
            TestCommands {
                full: vec!["echo ok".into()],
                ..TestCommands::default()
            },
        );
        add_stage(&mut daemon, &run, "one");
        assert!(!pipeline(&daemon, &run.id)
            .iter()
            .any(Daemon::is_auto_verify));
    }
}

#[test]
fn a_failed_verification_starts_an_agent_with_the_log_in_its_brief() {
    let mut f = VerifyFixture::new("verify-fail", FAIL, TestingSettings::default());
    let run_id = f.run.id.clone();
    let stage = f.run_verify();
    let check = checks(&f.daemon).pop().unwrap();
    assert_eq!(check.status, CheckState::Fail);
    assert_eq!(check.failing_command.as_deref(), Some(FAIL));
    // The e2e script after it never ran.
    assert!(!log_of(&check).contains("e2e-ok"));

    // Only now an agent starts: an attempt of the verify stage.
    let attempt = f
        .daemon
        .active_attempt(&run_id, &stage.id)
        .unwrap()
        .expect("an attempt for the agent");
    assert!(attempt.agent_id.is_some(), "the agent was started");
    assert_eq!(stage.status, StageStatus::Running);
    let brief = f.daemon.worker_brief(&attempt, &stage).unwrap();
    for text in [
        "FINAL VERIFICATION FAILED",
        FAIL,
        "about-to-fail",
        &check.log_path,
        "git bisect",
        "--proposed",
        "sambl workspace knowledge miss --run",
        "sambl check run --final",
    ] {
        assert!(brief.contains(text), "missing {text:?} in {brief}");
    }
    assert_eq!(messages(&f.daemon, "verify_failed").len(), 1);
    // Its dispatch while the agent works does not run the checks again.
    let before = checks(&f.daemon).len();
    let stage = f.daemon.journal.stage(&run_id, &stage.id).unwrap().unwrap();
    f.daemon.dispatch_stage(&run_id, &stage).unwrap();
    assert_eq!(checks(&f.daemon).len(), before);

    // The agent runs the final checks in its own checkout.
    let agent = attempt.agent_id.clone().unwrap();
    let (id, _, _) = f
        .daemon
        .start_attempt_check(
            &run_id,
            &attempt.id,
            &agent,
            None,
            true,
            Vec::new(),
            None,
            CheckWhere::Auto,
            CommandLimits::default(),
            false,
        )
        .unwrap();
    let rerun = f.daemon.journal.check(&id).unwrap().unwrap();
    assert_eq!(rerun.purpose, CheckPurpose::Attempt);
    assert_eq!(rerun.mode, Some(FinalVerificationMode::FullSuitesE2e));
    assert_eq!(rerun.status, CheckState::Fail);
    f.finish();
}

#[test]
fn a_merge_conflict_starts_an_agent_to_resolve_it() {
    let mut f = VerifyFixture::new(
        "verify-conflict",
        "echo suites-ok",
        TestingSettings::default(),
    );
    let run_id = f.run.id.clone();
    // The base changes the file the plan changed.
    commit(&f.repo, "work.txt", "base side\n", "base work");
    let stage = f.run_verify();
    let check = checks(&f.daemon).pop().unwrap();
    assert_eq!(check.status, CheckState::Fail);
    assert!(check
        .failing_command
        .as_deref()
        .unwrap()
        .starts_with("git merge"));
    let last = check.last_lines.clone().unwrap();
    assert!(
        last.contains("work.txt") && last.contains("conflicts"),
        "{last}"
    );
    // No command ran; the plan worktree is left clean.
    assert_eq!(check.results.len(), 1);
    let worktree = f.daemon.run_by_id(&run_id).unwrap().branches[0]
        .worktree
        .clone();
    assert!(worktrees::is_clean(Path::new(&worktree)).unwrap());
    let attempt = f
        .daemon
        .active_attempt(&run_id, &stage.id)
        .unwrap()
        .unwrap();
    assert!(attempt.agent_id.is_some());
    let brief = f.daemon.worker_brief(&attempt, &stage).unwrap();
    assert!(brief.contains("could not be merged"), "{brief}");
    assert!(brief.contains("work.txt"), "{brief}");
    f.finish();
}

#[test]
fn a_cancelled_verification_fails_its_stage_and_a_retry_runs_it_again() {
    let mut f = VerifyFixture::new(
        "verify-cancel",
        "echo suites-ok",
        TestingSettings::default(),
    );
    let run_id = f.run.id.clone();
    // Serving: the checks run on a thread, so they can be cancelled.
    f.daemon.serving = true;
    set_status(
        &mut f.daemon,
        &run_id,
        &f.work.clone(),
        StageStatus::Skipped,
    );
    let verify = f.verify_stage();
    // A slow final list for this run.
    write_commands(
        &mut f.daemon,
        &f.run.clone(),
        TestCommands {
            full: vec![SLOW.into()],
            ..TestCommands::default()
        },
    );
    set_status(&mut f.daemon, &run_id, &verify.id, StageStatus::Running);
    let running = f
        .daemon
        .running_final_check(&run_id)
        .unwrap()
        .expect("running");
    // Landing waits for it.
    let land = f.daemon.execute(Command::RunLand {
        run_id: run_id.clone(),
        repos: None,
        expect: Vec::new(),
        skip_verify: None,
        allow_failed: None,
        by: None,
    });
    assert!(
        matches!(land, Err(DaemonError::Rejected(m)) if m.contains("Verify plan checks are running"))
    );
    f.daemon
        .execute(Command::CheckCancel {
            check_id: running.id.clone(),
            by: None,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        f.daemon.poll_exits().unwrap();
        if f.daemon.journal.check(&running.id).unwrap().unwrap().status != CheckState::Running {
            break;
        }
        assert!(Instant::now() < deadline, "the cancel did not land");
        std::thread::sleep(Duration::from_millis(50));
    }
    let cancelled = f.daemon.journal.check(&running.id).unwrap().unwrap();
    assert_eq!(cancelled.status, CheckState::Cancelled);
    assert!(cancelled.last_lines.unwrap().contains("cancelled by user"));
    let stage = f
        .daemon
        .journal
        .stage(&run_id, &verify.id)
        .unwrap()
        .unwrap();
    assert_eq!(stage.status, StageStatus::Failed);
    assert!(f
        .daemon
        .active_attempt(&run_id, &verify.id)
        .unwrap()
        .is_none());

    // Run again: the checks start over (inline now, and they pass).
    f.daemon.serving = false;
    write_commands(
        &mut f.daemon,
        &f.run.clone(),
        TestCommands {
            full: vec!["echo suites-ok".into()],
            ..TestCommands::default()
        },
    );
    f.daemon
        .execute(Command::CheckRerun {
            full: false,
            check_id: running.id.clone(),
        })
        .unwrap();
    let stage = f
        .daemon
        .journal
        .stage(&run_id, &verify.id)
        .unwrap()
        .unwrap();
    assert_eq!(stage.status, StageStatus::Done);
    assert_eq!(checks(&f.daemon).pop().unwrap().status, CheckState::Pass);
    f.finish();
}

pub(crate) fn land(daemon: &mut Daemon, run_id: &RunId) {
    land_with(daemon, run_id, None, None, None).unwrap();
}

/// `RunLand` at the tips the preview shows, with these overrides and `by`.
pub(crate) fn land_with(
    daemon: &mut Daemon,
    run_id: &RunId,
    skip_verify: Option<&str>,
    allow_failed: Option<&str>,
    by: Option<&str>,
) -> Result<Vec<u64>, DaemonError> {
    let preview = daemon.land_preview(run_id, None).unwrap();
    let expect = preview
        .repos
        .iter()
        .map(|repo| LandExpectation {
            repo: repo.repo.clone(),
            base_sha: repo.base_sha.clone(),
            plan_sha: repo.plan_sha.clone(),
        })
        .collect();
    daemon.execute(Command::RunLand {
        run_id: run_id.clone(),
        repos: None,
        expect,
        skip_verify: skip_verify.map(str::to_string),
        allow_failed: allow_failed.map(str::to_string),
        by: by.map(str::to_string),
    })
}

/// Journal `status` for a stage as it stands (no transition rules), as a
/// stage set by hand after running would be.
fn force_status(daemon: &mut Daemon, run_id: &RunId, stage_id: &StageId, status: StageStatus) {
    daemon
        .journal
        .append(&Event::StageUpdated {
            run_id: run_id.clone(),
            stage_id: stage_id.clone(),
            status,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        })
        .unwrap();
}

/// run-459355: its Verify plan stage set failed by hand, then landed. Land
/// refuses while Sambl's Verify plan stage has not passed; an agent cannot
/// skip it (a brief asks the user); the user lands past it with a reason,
/// recorded on the landing.
#[test]
fn a_failed_verify_stage_refuses_landing_until_the_user_lands_past_it() {
    let mut f = VerifyFixture::new("gate-failed", "echo suites-ok", TestingSettings::default());
    let run_id = f.run.id.clone();
    let verify = f.verify_stage();
    force_status(&mut f.daemon, &run_id, &verify.id, StageStatus::Failed);
    set_status(
        &mut f.daemon,
        &run_id,
        &f.work.clone(),
        StageStatus::Skipped,
    );
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    let reason = preview.repos[0]
        .blocking
        .iter()
        .find(|reason| reason.contains("Verify plan stage"))
        .unwrap_or_else(|| panic!("{preview:?}"))
        .clone();
    assert!(
        reason.starts_with(&format!("plan {}:", run_id.0))
            && reason.contains(&verify.id.0)
            && reason.contains("it is failed")
            && reason.contains("--skip-verify --reason"),
        "{reason}"
    );
    let refused = land_with(&mut f.daemon, &run_id, None, None, None)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("has not passed"), "{refused}");
    let empty = land_with(&mut f.daemon, &run_id, Some(" "), None, None)
        .unwrap_err()
        .to_string();
    assert!(empty.contains("needs a reason"), "{empty}");

    // An agent (a role pane too) may not skip it: a brief asks the user.
    let agent = land_with(
        &mut f.daemon,
        &run_id,
        Some("the release is due"),
        None,
        Some("agent-coordinator"),
    )
    .unwrap_err()
    .to_string();
    assert!(agent.contains("only the user can skip Verify"), "{agent}");
    let brief = f
        .daemon
        .journal
        .open_briefs()
        .unwrap()
        .into_iter()
        .find(|brief| brief.title.contains("without a passing Verify plan"))
        .expect("a brief to the user");
    assert_eq!(brief.to, BriefTarget::User);
    assert!(brief.actions.iter().any(|action| matches!(
        &action.command,
        Some(Command::RunLand { skip_verify: Some(why), by: None, .. }) if why == "the release is due"
    )));
    assert!(f.daemon.run_by_id(&run_id).unwrap().branches[0]
        .landed
        .is_none());

    // The user lands past it; the landing records who and why.
    land_with(
        &mut f.daemon,
        &run_id,
        Some("hotfix for a customer"),
        None,
        None,
    )
    .unwrap();
    let landed = f.daemon.run_by_id(&run_id).unwrap().branches[0]
        .landed
        .clone()
        .expect("landed");
    assert_eq!(landed.overrides.len(), 1, "{:?}", landed.overrides);
    assert!(
        landed.overrides[0].starts_with("skip-verify by the user: hotfix for a customer (plan "),
        "{:?}",
        landed.overrides
    );
    f.finish();
}

/// A hand-added stage titled "Verify plan: ..." (kind verify) is not
/// Sambl's Verify plan stage: failed, it is a failed stage, which an agent
/// may land past with a reason.
#[test]
fn a_failed_hand_added_verify_plan_stage_is_a_failed_stage_allow_failed_lands_past() {
    let dir = Dir::new("gate-hand-verify");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    // No test commands: Sambl adds no Verify plan stage of its own.
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    daemon
        .execute(Command::PlanAddStage {
            run_id: run.id.clone(),
            stage_kind: StageKind::Verify,
            title: "Verify plan: merge main, full suites + e2e".into(),
            spec: "verify".into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })
        .unwrap();
    let hand = pipeline(&daemon, &run.id).pop().unwrap();
    assert!(!Daemon::is_auto_verify(&hand));
    let branch = daemon.ensure_plan_branch(&run.id, None).unwrap().unwrap();
    commit(
        Path::new(&branch.worktree),
        "work.txt",
        "work\n",
        "plan work",
    );
    force_status(&mut daemon, &run.id, &hand.id, StageStatus::Failed);
    let preview = daemon.land_preview(&run.id, None).unwrap();
    let blocking = &preview.repos[0].blocking;
    assert!(
        blocking.iter().any(|reason| reason.contains(&hand.id.0)
            && reason.contains("failed")
            && reason.contains("--allow-failed --reason")),
        "{blocking:?}"
    );
    assert!(
        !blocking
            .iter()
            .any(|reason| reason.contains("--skip-verify")),
        "{blocking:?}"
    );
    let refused = land_with(&mut daemon, &run.id, None, None, None)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("failed"), "{refused}");
    land_with(
        &mut daemon,
        &run.id,
        None,
        Some("its checks ran by hand and passed"),
        Some("agent-orchestrator"),
    )
    .unwrap();
    let landed = daemon.run_by_id(&run.id).unwrap().branches[0]
        .landed
        .clone()
        .expect("landed");
    assert!(
        landed.overrides.len() == 1
            && landed.overrides[0].starts_with(
                "allow-failed by agent-orchestrator: its checks ran by hand and passed ("
            ),
        "{:?}",
        landed.overrides
    );
}

/// A plan whose stages were all done before its workspace had test
/// commands has no Verify plan stage: the preview says Land adds it, Land
/// adds it and refuses until it passed, then lands.
#[test]
fn a_finished_unlanded_plan_gets_its_verify_stage_at_land() {
    let dir = Dir::new("gate-finished");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    let work = add_stage(&mut daemon, &run, "work");
    let branch = daemon.ensure_plan_branch(&run.id, None).unwrap().unwrap();
    commit(
        Path::new(&branch.worktree),
        "work.txt",
        "work\n",
        "plan work",
    );
    force_status(&mut daemon, &run.id, &work, StageStatus::Done);
    write_commands(
        &mut daemon,
        &run,
        TestCommands {
            full: vec!["echo suites-ok".into()],
            ..TestCommands::default()
        },
    );
    // A dispatch adds none to a finished plan.
    daemon.reconcile_runnable_stage(&run.id).unwrap();
    assert!(!pipeline(&daemon, &run.id)
        .iter()
        .any(Daemon::is_auto_verify));
    let preview = daemon.land_preview(&run.id, None).unwrap();
    assert!(
        preview.repos[0]
            .blocking
            .iter()
            .any(|reason| reason.contains("Verify plan has not run")
                && reason.contains("Land adds its stage")),
        "{preview:?}"
    );
    // Land adds it; it has not run yet, so Land refuses.
    let refused = land_with(&mut daemon, &run.id, None, None, None)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("has not passed"), "{refused}");
    let verify = pipeline(&daemon, &run.id)
        .into_iter()
        .find(Daemon::is_auto_verify)
        .expect("added at Land");
    assert_eq!(verify.status, StageStatus::Queued);
    // Once it passed, the plan lands.
    set_status(&mut daemon, &run.id, &verify.id, StageStatus::Running);
    assert_eq!(
        stage_of(&daemon, &run.id, &verify.id).status,
        StageStatus::Done
    );
    land(&mut daemon, &run.id);
    let landed = daemon.run_by_id(&run.id).unwrap().branches[0]
        .landed
        .clone()
        .expect("landed");
    assert!(landed.overrides.is_empty(), "{:?}", landed.overrides);
}

fn remove_stage(
    daemon: &mut Daemon,
    run_id: &RunId,
    stage_id: &StageId,
    reason: Option<&str>,
    by: Option<&str>,
) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::PlanRemoveStage {
        run_id: run_id.clone(),
        stage_id: stage_id.clone(),
        reason: reason.map(str::to_string),
        by: by.map(str::to_string),
    })
}

/// run-464698: removing Sambl's Verify plan stage dropped the Land gate.
/// Removing it before it passed is a skip of the final verification: it
/// needs a reason, an agent (a role pane too) is refused and a brief asks
/// the user; the user's removal is recorded on the plan and its landing,
/// and Verify is not added again.
#[test]
fn removing_the_verify_stage_is_the_users_skip_with_a_reason() {
    let mut f = VerifyFixture::new("gate-remove", "echo suites-ok", TestingSettings::default());
    let run_id = f.run.id.clone();
    let verify = f.verify_stage();
    let refused = remove_stage(&mut f.daemon, &run_id, &verify.id, None, None)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("needs --reason") && refused.contains(&verify.id.0),
        "{refused}"
    );
    let blank = remove_stage(&mut f.daemon, &run_id, &verify.id, Some(" "), None)
        .unwrap_err()
        .to_string();
    assert!(blank.contains("needs --reason"), "{blank}");

    // From an agent: refused, and an approval brief asks the user.
    let agent = remove_stage(
        &mut f.daemon,
        &run_id,
        &verify.id,
        Some("suites are slow"),
        Some("agent-coordinator"),
    )
    .unwrap_err()
    .to_string();
    assert!(agent.contains("only the user can skip Verify"), "{agent}");
    let brief = f
        .daemon
        .journal
        .open_briefs()
        .unwrap()
        .into_iter()
        .find(|brief| brief.title.contains("Remove the Verify plan"))
        .expect("a brief to the user");
    assert_eq!(brief.to, BriefTarget::User);
    assert_eq!(brief.kind.as_deref(), Some(BRIEF_KIND_APPROVAL));
    let action = brief
        .actions
        .iter()
        .find_map(|action| action.command.clone())
        .expect("its Remove anyway action");
    assert!(
        matches!(&action, Command::PlanRemoveStage { reason: Some(why), by: None, .. } if why == "suites are slow"),
        "{action:?}"
    );
    assert!(pipeline(&f.daemon, &run_id)
        .iter()
        .any(Daemon::is_auto_verify));
    assert!(f
        .daemon
        .journal
        .verify_skip_recorded(&run_id)
        .unwrap()
        .is_none());

    // The user's answer removes it; the skip is recorded on the plan.
    f.daemon.execute(action).unwrap();
    assert_eq!(
        f.daemon.journal.verify_skip_recorded(&run_id).unwrap(),
        Some((verify.id.clone(), "suites are slow".to_string()))
    );
    let told = messages(&f.daemon, "verify_skipped");
    assert!(
        told.iter()
            .any(|message| message.body.contains("suites are slow")),
        "{told:?}"
    );
    // Not added again, by a dispatch or at Land; Land records the skip.
    let work = f.work.clone();
    set_status(&mut f.daemon, &run_id, &work, StageStatus::Skipped);
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert!(!pipeline(&f.daemon, &run_id)
        .iter()
        .any(Daemon::is_auto_verify));
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    assert!(
        !preview.repos[0]
            .blocking
            .iter()
            .any(|reason| reason.contains("Verify")),
        "{preview:?}"
    );
    land_with(&mut f.daemon, &run_id, None, None, None).unwrap();
    assert!(!pipeline(&f.daemon, &run_id)
        .iter()
        .any(Daemon::is_auto_verify));
    let landed = f.daemon.run_by_id(&run_id).unwrap().branches[0]
        .landed
        .clone()
        .expect("landed");
    assert_eq!(landed.overrides.len(), 1, "{:?}", landed.overrides);
    assert!(
        landed.overrides[0].starts_with("skip-verify by the user: suites are slow (plan ")
            && landed.overrides[0].contains(&verify.id.0),
        "{:?}",
        landed.overrides
    );
    f.finish();
}

/// A Verify plan stage gone without a recorded skip (removed before the
/// gate existed, or by the journal directly) is added again: by the next
/// dispatch while stages are unfinished, else at Land, which refuses until
/// it passed. Only Sambl's own Verify counts, not a verify stage added by
/// hand.
#[test]
fn a_missing_verify_stage_without_a_recorded_skip_is_added_again_and_blocks_land() {
    let mut f = VerifyFixture::new("gate-missing", "echo suites-ok", TestingSettings::default());
    let run_id = f.run.id.clone();
    let first = f.verify_stage();
    let gone = |daemon: &mut Daemon, stage: &StageId| {
        daemon
            .journal
            .append(&Event::StageRemoved {
                run_id: run_id.clone(),
                stage_id: stage.clone(),
                verify_skip: None,
            })
            .unwrap();
    };
    gone(&mut f.daemon, &first.id);
    // The work stage is unfinished: the next dispatch adds it again.
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    let again = f.verify_stage();
    assert_ne!(again.id, first.id);
    assert_eq!(again.status, StageStatus::Queued);

    // Gone again with every stage finished, beside a hand-added verify
    // stage that is done: Land adds it back and refuses.
    f.daemon
        .execute(Command::PlanAddStage {
            run_id: run_id.clone(),
            stage_kind: StageKind::Verify,
            title: "Verify plan: suites by hand".into(),
            spec: "verify".into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })
        .unwrap();
    let hand = pipeline(&f.daemon, &run_id)
        .into_iter()
        .find(|stage| stage.kind == StageKind::Verify && !stage.auto_added)
        .unwrap();
    gone(&mut f.daemon, &again.id);
    let work = f.work.clone();
    force_status(&mut f.daemon, &run_id, &work, StageStatus::Done);
    force_status(&mut f.daemon, &run_id, &hand.id, StageStatus::Done);
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    let reason = preview.repos[0]
        .blocking
        .iter()
        .find(|reason| reason.contains("Verify plan has not run"))
        .unwrap_or_else(|| panic!("{preview:?}"))
        .clone();
    assert!(
        reason.contains("Only Sambl's own Verify plan stage counts") && reason.contains(&hand.id.0),
        "{reason}"
    );
    let refused = land_with(&mut f.daemon, &run_id, None, None, None)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("has not passed")
            && refused.contains("Only Sambl's own Verify plan stage counts"),
        "{refused}"
    );
    let back = f.verify_stage();
    assert!(back.id != first.id && back.id != again.id);
    assert!(f.daemon.run_by_id(&run_id).unwrap().branches[0]
        .landed
        .is_none());
    f.finish();
}

#[test]
fn a_failure_after_landing_raises_attention_and_the_user_picks_the_fix_plan() {
    let after = TestingSettings {
        final_verification: FinalVerification {
            mode: Some(FinalVerificationMode::FullSuites),
            when: Some(FinalVerificationWhen::AfterLanding),
            scope: None,
        },
        ..TestingSettings::default()
    };
    let mut f = VerifyFixture::new("after-landing", FAIL, after);
    let run_id = f.run.id.clone();
    assert!(!pipeline(&f.daemon, &run_id)
        .iter()
        .any(Daemon::is_auto_verify));
    set_status(
        &mut f.daemon,
        &run_id,
        &f.work.clone(),
        StageStatus::Skipped,
    );
    land(&mut f.daemon, &run_id);
    let landed = git(&f.repo, &["rev-parse", "main"]);

    let check = checks(&f.daemon).pop().expect("a check after landing");
    assert_eq!(check.purpose, CheckPurpose::AfterLanding);
    assert_eq!(check.commit.as_deref(), Some(landed.as_str()));
    assert_eq!(check.status, CheckState::Fail);
    // It ran in a checkout of its own, removed since; the base is untouched.
    let dir = &check.commands[0].dir;
    assert!(dir.contains("sambl-checks"), "{dir}");
    assert!(!Path::new(dir).exists());
    assert_eq!(git(&f.repo, &["rev-parse", "main"]), landed);
    // The e2e script is not part of full-suites.
    assert!(!check
        .commands
        .iter()
        .any(|step| step.command == "echo e2e-ok"));

    let item = f
        .daemon
        .attention()
        .unwrap()
        .into_iter()
        .find(|item| item.id == after_landing_check_attention_id(&run_id))
        .expect("the after-landing item");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_AFTER_LANDING_CHECK));
    assert_eq!(item.check_id.as_deref(), Some(check.id.as_str()));
    assert!(
        item.label.contains("Nothing was reverted"),
        "{}",
        item.label
    );
    let told = messages(&f.daemon, "after_landing_failed");
    assert_eq!(told.len(), 1);
    assert!(told[0].body.contains("sambl check fix"), "{}", told[0].body);

    // The user picks this plan: a proposed fix stage, the item goes.
    f.daemon
        .execute(Command::CheckProposeFix {
            check_id: check.id.clone(),
            target: FixTarget::ThisPlan,
        })
        .unwrap();
    let fix = pipeline(&f.daemon, &run_id).pop().unwrap();
    assert!(fix.title.starts_with("Fix after landing"), "{}", fix.title);
    assert!(!fix.accepted, "proposed, not started");
    assert!(fix.spec.contains("about-to-fail") && fix.spec.contains("fix forward"));
    assert!(f
        .daemon
        .attention()
        .unwrap()
        .iter()
        .all(|item| item.kind.as_deref() != Some(ATTENTION_AFTER_LANDING_CHECK)));

    // Run again: the same failure; this time into a new plan.
    f.daemon
        .execute(Command::CheckRerun {
            full: false,
            check_id: check.id.clone(),
        })
        .unwrap();
    let again = checks(&f.daemon).pop().unwrap();
    assert_ne!(again.id, check.id);
    assert_eq!(again.status, CheckState::Fail);
    let plans_before = f.daemon.journal.runs().unwrap().len();
    f.daemon
        .execute(Command::CheckProposeFix {
            check_id: again.id.clone(),
            target: FixTarget::NewPlan,
        })
        .unwrap();
    let runs = f.daemon.journal.runs().unwrap();
    assert_eq!(runs.len(), plans_before + 1);
    let new_plan = runs.last().unwrap();
    assert_eq!(new_plan.root, f.run.root);
    // The new plan verifies before landing (the default): its Verify plan
    // stage comes after the fix.
    let stages = pipeline(&f.daemon, &new_plan.id);
    assert_eq!(stages.len(), 2);
    assert!(stages[0].title.starts_with("Fix after landing"));
    assert!(Daemon::is_auto_verify(&stages[1]));
    // A passing check is not a failure to fix.
    let refused = f.daemon.execute(Command::CheckProposeFix {
        check_id: "check-none".into(),
        target: FixTarget::ThisPlan,
    });
    assert!(refused.is_err());
    f.finish();
}

fn stage_of(daemon: &Daemon, run_id: &RunId, stage_id: &StageId) -> Stage {
    daemon.journal.stage(run_id, stage_id).unwrap().unwrap()
}

fn plan_tip(daemon: &Daemon, run_id: &RunId, repo: &Path) -> String {
    let branch = daemon.run_by_id(run_id).unwrap().branches[0]
        .plan_branch
        .clone();
    git(repo, &["rev-parse", &branch])
}

fn plan_worktree(daemon: &Daemon, run_id: &RunId) -> PathBuf {
    PathBuf::from(&daemon.run_by_id(run_id).unwrap().branches[0].worktree)
}

#[test]
fn a_stage_merged_after_the_verification_queues_verify_plan_again() {
    let mut f = VerifyFixture::new("verify-stale", "echo suites-ok", TestingSettings::default());
    let run_id = f.run.id.clone();
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    let first = checks(&f.daemon).pop().unwrap();
    assert_eq!(first.status, CheckState::Pass);
    // The check records the plan tip it verified.
    let tip = plan_tip(&f.daemon, &run_id, &f.repo);
    assert_eq!(first.commit.as_deref(), Some(tip.as_str()));

    // Verified at the tip: nothing is queued again.
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert_eq!(
        stage_of(&f.daemon, &run_id, &stage.id).status,
        StageStatus::Done
    );
    assert!(messages(&f.daemon, "verify_requeued").is_empty());
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    let verification = preview.repos[0].verification.clone().unwrap();
    assert_eq!(verification.check_id, first.id);
    assert_eq!(verification.commits_since, 0);

    // A stage added after it is done goes after it; its work merges.
    let fix = add_stage(&mut f.daemon, &f.run, "fix");
    let order: Vec<StageId> = pipeline(&f.daemon, &run_id)
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(order, [f.work.clone(), stage.id.clone(), fix.clone()]);
    let worktree = plan_worktree(&f.daemon, &run_id);
    commit(&worktree, "fix.txt", "fix\n", "fix work");
    set_status(&mut f.daemon, &run_id, &fix, StageStatus::Skipped);
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();

    // Stale: queued again, last in the plan, and the orchestrator is told.
    let order = pipeline(&f.daemon, &run_id);
    let last = order.last().unwrap();
    assert_eq!(last.id, stage.id);
    assert_eq!(last.status, StageStatus::Queued);
    let requeued = messages(&f.daemon, "verify_requeued");
    assert_eq!(requeued.len(), 1);
    assert!(
        requeued[0].body.contains("1 commit since") && requeued[0].body.contains(&first.id),
        "{}",
        requeued[0].body
    );
    // The preview reports it, and landing waits until it passed again.
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    let verification = preview.repos[0].verification.clone().unwrap();
    assert_eq!(verification.verified_sha, tip);
    assert_eq!(verification.commits_since, 1);
    assert!(
        matches!(preview.repos[0].blocking.as_slice(), [reason]
            if reason.contains("it is queued") && reason.contains(&format!("moved on since its pass ({})", first.id))),
        "{preview:?}"
    );
    // Dispatching again does not queue it twice.
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert_eq!(messages(&f.daemon, "verify_requeued").len(), 1);

    // It runs again, on the new tip, and passes.
    set_status(&mut f.daemon, &run_id, &stage.id, StageStatus::Running);
    assert_eq!(
        stage_of(&f.daemon, &run_id, &stage.id).status,
        StageStatus::Done
    );
    let second = checks(&f.daemon).pop().unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!(second.status, CheckState::Pass);
    let tip = plan_tip(&f.daemon, &run_id, &f.repo);
    assert_eq!(second.commit.as_deref(), Some(tip.as_str()));
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert_eq!(
        stage_of(&f.daemon, &run_id, &stage.id).status,
        StageStatus::Done
    );
    assert_eq!(messages(&f.daemon, "verify_requeued").len(), 1);
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    assert_eq!(
        preview.repos[0]
            .verification
            .as_ref()
            .unwrap()
            .commits_since,
        0
    );

    // A commit that changes nothing (a merge of what was verified) keeps
    // the verification current.
    git(
        &worktree,
        &["commit", "-q", "--allow-empty", "-m", "empty merge"],
    );
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert_eq!(
        stage_of(&f.daemon, &run_id, &stage.id).status,
        StageStatus::Done
    );
    f.finish();
}

/// Run the passed Verify plan stage again ("Run again" on its latest
/// check) and return its new check.
fn verify_again(f: &mut VerifyFixture, stage: &StageId) -> Check {
    let run_id = f.run.id.clone();
    let last = checks(&f.daemon).pop().unwrap();
    f.daemon
        .execute(Command::CheckRerun {
            check_id: last.id,
            full: false,
        })
        .unwrap();
    assert_eq!(
        stage_of(&f.daemon, &run_id, stage).status,
        StageStatus::Done
    );
    let check = checks(&f.daemon).pop().unwrap();
    assert_eq!(check.status, CheckState::Pass, "{}", checks::report(&check));
    check
}

/// The test commands of `check` and the check an unchanged one names.
fn not_run(check: &Check) -> Vec<(&str, Option<&str>)> {
    check
        .commands
        .iter()
        .filter(|step| step.kind == CheckStepKind::Test)
        .map(|step| (step.command.as_str(), step.unchanged_since.as_deref()))
        .collect()
}

#[test]
fn a_verification_after_a_pass_skips_an_unchanged_tree_and_runs_a_changed_one() {
    let mut f = VerifyFixture::new(
        "verify-incremental",
        "echo suites-ok",
        TestingSettings::default(),
    );
    let run_id = f.run.id.clone();
    // The first verification of a plan is always full.
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    let first = checks(&f.daemon).pop().unwrap();
    assert_eq!(first.status, CheckState::Pass);
    let worktree = plan_worktree(&f.daemon, &run_id);
    let tree = git(&worktree, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!(first.trees.len(), 1);
    assert_eq!(first.trees[0].tree, tree);
    assert_eq!(first.trees[0].unchanged_since, None);
    assert_eq!(
        first.trees[0].reason,
        "no earlier passing verification of this plan"
    );
    assert_eq!(first.unchanged_commands(), 0);

    // Nothing changed: every command keeps that pass, with the evidence.
    let second = verify_again(&mut f, &stage.id);
    let evidence = format!("unchanged since {} (tree {})", first.id, &tree[..10]);
    assert_eq!(
        not_run(&second),
        [
            ("echo lint-ok", Some(first.id.as_str())),
            ("echo suites-ok", Some(first.id.as_str())),
            ("echo e2e-ok", Some(first.id.as_str())),
        ]
    );
    assert_eq!(
        second.trees[0].unchanged_since.as_deref(),
        Some(first.id.as_str())
    );
    // Each step names the check that ran it, its level and when.
    let step_evidence = format!("unchanged since {} (passed at full, just now)", first.id);
    assert!(second
        .results
        .iter()
        .skip(1)
        .all(|result| result.status == CheckState::Pass
            && result.detail.as_deref() == Some(step_evidence.as_str())));
    let log = log_of(&second);
    assert!(
        log.contains(&format!("# not run: {step_evidence}")),
        "{log}"
    );
    assert!(!log.contains("\nlint-ok"), "{log}");
    let passed = messages(&f.daemon, "verify_passed");
    let body = &passed.last().unwrap().body;
    assert!(body.contains("3 more not run"), "{body}");
    assert!(
        body.contains(&format!("the plan: {evidence}: 3 commands not run")),
        "{body}"
    );

    // Still nothing changed: the evidence stays the check that ran them.
    let third = verify_again(&mut f, &stage.id);
    assert!(not_run(&third)
        .iter()
        .all(|(_, since)| *since == Some(first.id.as_str())));

    // A commit on the plan branch: its commands run again.
    commit(&worktree, "more.txt", "more\n", "more work");
    let fourth = verify_again(&mut f, &stage.id);
    assert_eq!(fourth.unchanged_commands(), 0);
    assert!(
        fourth.trees[0].reason.starts_with(&format!(
            "changed since {} (tree {} -> ",
            third.id,
            &tree[..10]
        )),
        "{}",
        fourth.trees[0].reason
    );
    assert!(log_of(&fourth).contains("lint-ok"));

    // The base moved: its merge brings changes, so everything runs.
    commit(&f.repo, "base2.txt", "base\n", "base work");
    let fifth = verify_again(&mut f, &stage.id);
    assert_eq!(fifth.unchanged_commands(), 0);
    assert_eq!(fifth.trees[0].reason, "the merge of main brought changes");
    // Unchanged again after that.
    let sixth = verify_again(&mut f, &stage.id);
    assert_eq!(sixth.unchanged_commands(), 3);

    // The user asks for a full run: nothing is skipped, once.
    f.daemon
        .execute(Command::CheckRerun {
            check_id: sixth.id.clone(),
            full: true,
        })
        .unwrap();
    let full = checks(&f.daemon).pop().unwrap();
    assert_eq!(full.status, CheckState::Pass);
    assert!(full.full_requested);
    assert_eq!(full.unchanged_commands(), 0);
    assert_eq!(full.trees[0].reason, "full run: the user asked for one");
    let after = verify_again(&mut f, &stage.id);
    assert!(!after.full_requested);
    assert_eq!(after.unchanged_commands(), 3);
    assert!(not_run(&after)
        .iter()
        .all(|(_, since)| *since == Some(full.id.as_str())));
    f.finish();
}

/// A Verify retry after the base moved runs only the commands whose
/// declared inputs the merge changed; commands without inputs run as
/// before ("the merge of main brought changes").
#[test]
fn a_verification_after_the_base_moved_runs_only_commands_whose_inputs_changed() {
    let mut f = VerifyFixture::new(
        "verify-inputs",
        "echo suites-ok",
        TestingSettings::default(),
    );
    crate::check_reuse_tests::areas_layout(&f.repo);
    write_commands(
        &mut f.daemon,
        &f.run,
        TestCommands {
            full: vec![
                "[sambl inputs=area:rust] echo rust-suite-ok".into(),
                "[sambl inputs=area:ui] echo ui-suite-ok".into(),
            ],
            ..TestCommands::default()
        },
    );
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    let first = checks(&f.daemon).pop().unwrap();
    assert_eq!(first.status, CheckState::Pass, "{}", log_of(&first));
    assert_eq!(first.unchanged_commands(), 0);

    // The base moved in docs only: the merge brings changes, so the
    // commands without inputs run; those with inputs keep their pass.
    commit(&f.repo, "docs/notes.md", "base notes\n", "base docs");
    let docs = verify_again(&mut f, &stage.id);
    let one = Some(first.id.as_str());
    assert_eq!(
        not_run(&docs),
        [
            ("echo lint-ok", None),
            ("echo suites-ok", None),
            ("echo e2e-ok", None),
            ("echo rust-suite-ok", one),
            ("echo ui-suite-ok", one),
        ]
    );
    assert!(
        docs.trees[0].reason.starts_with(
            "the merge of main brought changes; 2 commands are not run: their own inputs are unchanged"
        ),
        "{}",
        docs.trees[0].reason
    );
    let log = log_of(&docs);
    assert!(log.contains("its other commands run"), "{log}");
    assert!(
        log.contains(&format!(
            "# not run: unchanged since {}: packages/ui, packages/wire, apps/shell/tauri.conf.json, apps/mobile/src/plans/order.ts (passed at full",
            first.id
        )),
        "{log}"
    );

    // The base moved in the UI: the UI suite runs, the Rust one does not.
    crate::check_reuse_tests::put(&f.repo, "packages/ui/src/app.tsx", "// base ui\n");
    git(&f.repo, &["commit", "-q", "-am", "base ui"]);
    let ui = verify_again(&mut f, &stage.id);
    assert_eq!(
        not_run(&ui)[3..],
        [("echo rust-suite-ok", one), ("echo ui-suite-ok", None)]
    );
    // And in the daemon: the Rust suite runs, the UI one keeps the last pass.
    crate::check_reuse_tests::put(&f.repo, "packages/daemon/src/lib.rs", "// base daemon\n");
    git(&f.repo, &["commit", "-q", "-am", "base daemon"]);
    let rust = verify_again(&mut f, &stage.id);
    assert_eq!(
        not_run(&rust)[3..],
        [
            ("echo rust-suite-ok", None),
            ("echo ui-suite-ok", Some(ui.id.as_str()))
        ]
    );
    f.finish();
}

#[test]
fn a_plan_that_opts_out_of_incremental_verification_always_runs_everything() {
    let mut f = VerifyFixture::new(
        "verify-opt-out",
        "echo suites-ok",
        TestingSettings::default(),
    );
    let run_id = f.run.id.clone();
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    let mut settings = f.daemon.run_by_id(&run_id).unwrap().settings;
    settings.testing.final_verification.scope = Some(FinalVerificationScope::Full);
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings,
        })
        .unwrap();
    let again = verify_again(&mut f, &stage.id);
    assert_eq!(again.unchanged_commands(), 0);
    assert_eq!(
        again.trees[0].reason,
        "full run: incremental verification is off (final_verification_scope full, plan)"
    );
    f.finish();
}

#[test]
fn a_multi_repo_verification_runs_the_changed_repo_and_commands_across_repos() {
    let root = crate::tests::multi_repo_workspace("verify-multi", &["app", "site"], &[]);
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id =
        crate::tests::plan_on(&mut daemon, &root, "verify-multi", WorktreePolicy::Isolated);
    let run = daemon.run_by_id(&run_id).unwrap();
    for (repos, command) in [
        (vec!["app".to_string()], "echo app-ok"),
        (vec!["site".to_string()], "echo site-qa-ok"),
        (Vec::new(), "echo stack-e2e-ok"),
    ] {
        daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: workspace_key(&run.root, &run.id),
                entry_id: None,
                section: KnowledgeSection::TestCommands,
                title: String::new(),
                body: String::new(),
                paths: vec![],
                repos,
                risky: None,
                test_commands: Some(TestCommands {
                    full: vec![command.into()],
                    ..TestCommands::default()
                }),
                retire: false,
                by: None,
                anchors: Default::default(),
                scope: None,
            })
            .unwrap();
    }
    crate::tests::repo_attempt(&mut daemon, &run_id, "work", &["app", "site"]);
    // Its work is in: the stage is done (as a worker's merge leaves it).
    daemon
        .journal
        .append(&Event::StageUpdated {
            run_id: run_id.clone(),
            stage_id: StageId("work".into()),
            status: StageStatus::Done,
            progress: 1.0,
            done_items: 1,
            total_items: 1,
        })
        .unwrap();
    // The Verify plan stage comes with the next stage added.
    let later = add_stage(&mut daemon, &run, "later");
    set_status(&mut daemon, &run_id, &later, StageStatus::Skipped);
    let verify = pipeline(&daemon, &run_id)
        .into_iter()
        .find(Daemon::is_auto_verify)
        .unwrap();
    set_status(&mut daemon, &run_id, &verify.id, StageStatus::Running);
    let first = checks(&daemon).pop().unwrap();
    assert_eq!(first.status, CheckState::Pass, "{}", checks::report(&first));
    let repos: Vec<&str> = first.trees.iter().map(|tree| tree.repo.as_str()).collect();
    assert_eq!(repos, ["app", "site"]);
    assert_eq!(first.unchanged_commands(), 0);
    let sorted = |check: &Check| {
        let mut list: Vec<(String, Option<String>)> = not_run(check)
            .into_iter()
            .map(|(command, since)| (command.to_string(), since.map(str::to_string)))
            .collect();
        list.sort();
        list
    };

    // Only app moved: app's command and the one across repos run; the
    // site QA keeps its pass.
    let app = daemon
        .run_by_id(&run_id)
        .unwrap()
        .branches
        .iter()
        .find(|plan| plan.repo == "app")
        .unwrap()
        .worktree
        .clone();
    commit(Path::new(&app), "feature.ts", "feature\n", "app work");
    let rerun = |daemon: &mut Daemon| {
        let last = checks(daemon).pop().unwrap();
        daemon
            .execute(Command::CheckRerun {
                check_id: last.id,
                full: false,
            })
            .unwrap();
        let check = checks(daemon).pop().unwrap();
        assert_eq!(check.status, CheckState::Pass, "{}", checks::report(&check));
        check
    };
    let second = rerun(&mut daemon);
    assert_eq!(
        sorted(&second),
        [
            ("echo app-ok".to_string(), None),
            ("echo site-qa-ok".to_string(), Some(first.id.clone())),
            ("echo stack-e2e-ok".to_string(), None),
        ]
    );
    assert!(second.trees[0].reason.starts_with("changed since"));
    assert!(second.trees[1].reason.starts_with("unchanged since"));
    let report = checks::report(&second);
    assert!(
        report.contains("site: unchanged since") && report.contains(": 1 command not run"),
        "{report}"
    );
    assert!(
        report
            .contains("commands across the repos (they run when any repo changed): 1 command run"),
        "{report}"
    );

    // Nothing moved since: every command keeps a pass.
    let third = rerun(&mut daemon);
    assert_eq!(
        sorted(&third),
        [
            ("echo app-ok".to_string(), Some(second.id.clone())),
            ("echo site-qa-ok".to_string(), Some(first.id.clone())),
            ("echo stack-e2e-ok".to_string(), Some(second.id.clone())),
        ]
    );
    crate::tests::remove_multi_repo(&daemon, &root, &run_id);
}

/// A failing full run the user asked for keeps the stage's next run full.
#[test]
fn a_requested_full_run_stays_full_until_one_passes() {
    let mut f = VerifyFixture::new(
        "verify-full-sticky",
        "echo suites-ok",
        TestingSettings::default(),
    );
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    let first = checks(&f.daemon).pop().unwrap();
    // As if the user's full run failed: the request is on its record.
    let mut failed = first.clone();
    failed.id = "check-failed-full".into();
    failed.status = CheckState::Fail;
    failed.full_requested = true;
    f.daemon
        .journal
        .append(&Event::CheckStarted { check: failed })
        .unwrap();
    let again = verify_again(&mut f, &stage.id);
    assert!(again.full_requested);
    assert_eq!(again.unchanged_commands(), 0);
    let after = verify_again(&mut f, &stage.id);
    assert!(!after.full_requested);
    assert_eq!(after.unchanged_commands(), 3);
    f.finish();
}

/// A multi-repo workspace whose test commands are all scoped to a repo
/// (no command at the root) still gets its Verify plan stage, once the
/// plan has a branch to run them in.
#[test]
fn a_plan_whose_test_commands_are_all_repo_scoped_gets_its_verify_stage() {
    let root = crate::tests::multi_repo_workspace("verify-scoped", &["app", "site"], &[]);
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = crate::tests::plan_on(
        &mut daemon,
        &root,
        "verify-scoped",
        WorktreePolicy::Isolated,
    );
    let run = daemon.run_by_id(&run_id).unwrap();
    for (repo, command) in [("app", "echo app-ok"), ("site", "echo site-ok")] {
        daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: workspace_key(&run.root, &run.id),
                entry_id: None,
                section: KnowledgeSection::TestCommands,
                title: String::new(),
                body: String::new(),
                paths: vec![],
                repos: vec![repo.into()],
                risky: None,
                test_commands: Some(TestCommands {
                    full: vec![command.into()],
                    ..TestCommands::default()
                }),
                retire: false,
                by: None,
                anchors: Default::default(),
                scope: None,
            })
            .unwrap();
    }
    // No plan branch yet: no checkout to place the commands in.
    add_stage(&mut daemon, &run, "first");
    assert!(!pipeline(&daemon, &run_id)
        .iter()
        .any(Daemon::is_auto_verify));
    // The first stage's checkout makes the branch; the next dispatch adds it.
    crate::tests::repo_attempt(&mut daemon, &run_id, "work", &["app"]);
    daemon.reconcile_runnable_stage(&run_id).unwrap();
    let stages = pipeline(&daemon, &run_id);
    // It waits last while the work runs.
    assert_eq!(stages.last().unwrap().status, StageStatus::Queued);
    assert!(
        stages.last().is_some_and(Daemon::is_auto_verify),
        "{:?}",
        stages.iter().map(|s| &s.title).collect::<Vec<_>>()
    );
}

#[test]
fn landing_past_a_stale_verification_is_reported_not_refused() {
    let mut f = VerifyFixture::new("verify-land", "echo suites-ok", TestingSettings::default());
    let run_id = f.run.id.clone();
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    let verified = checks(&f.daemon).pop().unwrap();
    // Two commits reach the plan branch after it (a hand fix).
    let worktree = plan_worktree(&f.daemon, &run_id);
    commit(&worktree, "a.txt", "a\n", "hand fix a");
    commit(&worktree, "b.txt", "b\n", "hand fix b");
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    let verification = preview.repos[0].verification.clone().unwrap();
    assert_eq!(verification.check_id, verified.id);
    assert_eq!(verification.commits_since, 2);
    assert!(preview.repos[0].blocking.is_empty(), "{preview:?}");

    land(&mut f.daemon, &run_id);
    let notices = messages(&f.daemon, "land_unverified");
    assert_eq!(notices.len(), 1);
    assert!(
        notices[0].body.contains(&format!(
            "verified at {}, 2 commits since",
            &verification.verified_sha[..10]
        )),
        "{}",
        notices[0].body
    );
    // Landed: the base holds those commits, so nothing is stale any more.
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert_eq!(
        stage_of(&f.daemon, &run_id, &stage.id).status,
        StageStatus::Done
    );
    assert!(messages(&f.daemon, "verify_requeued").is_empty());
    f.finish();
}

/// A removal that recorded the user's skip keeps it removed.
#[test]
fn a_removed_verify_stage_is_not_added_again_when_the_plan_moves_on() {
    let mut f = VerifyFixture::new("verify-gone", "echo suites-ok", TestingSettings::default());
    let run_id = f.run.id.clone();
    // It passed once, then was removed before more work merged.
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    f.daemon
        .journal
        .append(&Event::StageRemoved {
            run_id: run_id.clone(),
            stage_id: stage.id.clone(),
            verify_skip: Some("verified by hand".into()),
        })
        .unwrap();
    let fix = add_stage(&mut f.daemon, &f.run, "fix");
    let worktree = plan_worktree(&f.daemon, &run_id);
    commit(&worktree, "fix.txt", "fix\n", "fix work");
    set_status(&mut f.daemon, &run_id, &fix, StageStatus::Skipped);
    let later = add_stage(&mut f.daemon, &f.run, "later");
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert!(!pipeline(&f.daemon, &run_id)
        .iter()
        .any(Daemon::is_auto_verify));
    assert!(messages(&f.daemon, "verify_requeued").is_empty());
    assert_eq!(
        stage_of(&f.daemon, &run_id, &later).status,
        StageStatus::Queued
    );
    // The preview still says the last verification is behind.
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    assert_eq!(
        preview.repos[0]
            .verification
            .as_ref()
            .unwrap()
            .commits_since,
        1
    );
    f.finish();
}

#[test]
fn a_running_verification_blocks_the_landing_preview() {
    let mut f = VerifyFixture::new("verify-running", SLOW, TestingSettings::default());
    let run_id = f.run.id.clone();
    f.daemon.serving = true;
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Running);
    let running = f
        .daemon
        .running_final_check(&run_id)
        .unwrap()
        .expect("running");
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    assert!(
        preview.repos[0]
            .blocking
            .iter()
            .any(|reason| reason.starts_with("plan ")
                && reason.contains("Verify plan checks are running")
                && reason.contains(&running.id)),
        "{preview:?}"
    );
    f.daemon
        .execute(Command::CheckCancel {
            check_id: running.id.clone(),
            by: None,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while f.daemon.journal.check(&running.id).unwrap().unwrap().status == CheckState::Running {
        f.daemon.poll_exits().unwrap();
        assert!(Instant::now() < deadline, "the cancel did not land");
        std::thread::sleep(Duration::from_millis(50));
    }
    f.finish();
}

#[test]
fn a_tip_whose_verification_failed_and_was_handled_is_not_queued_again() {
    let mut f = VerifyFixture::new(
        "verify-handled",
        "echo suites-ok",
        TestingSettings::default(),
    );
    let run_id = f.run.id.clone();
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    let passed = checks(&f.daemon).pop().unwrap();
    let worktree = plan_worktree(&f.daemon, &run_id);
    commit(&worktree, "late.txt", "late\n", "late work");
    let tip = plan_tip(&f.daemon, &run_id, &f.repo);
    // The stage's checks failed at the new tip and its agent finished the
    // stage without a commit (recorded by hand: no agent runs here).
    let failed = Check {
        id: "check-failed-at-tip".into(),
        commit: Some(tip),
        status: CheckState::Running,
        ..passed.clone()
    };
    f.daemon
        .journal
        .append(&Event::CheckStarted {
            check: failed.clone(),
        })
        .unwrap();
    f.daemon
        .journal
        .append(&Event::CheckFinished {
            finish: CheckFinish {
                check_id: failed.id.clone(),
                status: CheckState::Fail,
                finished_at: "2".into(),
                duration_ms: 1,
                failing_command: Some("echo suites-ok".into()),
                last_lines: None,
                log_path: failed.log_path.clone(),
                memory_limit_hit: None,
                checkout_changes: None,
                not_reusable: None,
                results: Vec::new(),
                remote: None,
            },
        })
        .unwrap();
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert_eq!(
        stage_of(&f.daemon, &run_id, &stage.id).status,
        StageStatus::Done
    );
    assert!(messages(&f.daemon, "verify_requeued").is_empty());
    // The preview still reports the last pass as behind.
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    let verification = preview.repos[0].verification.clone().unwrap();
    assert_eq!(verification.check_id, passed.id);
    assert_eq!(verification.commits_since, 1);

    // A fix commit after that failure is new: it runs again.
    commit(&worktree, "fixed.txt", "fixed\n", "agent fix");
    f.daemon.reconcile_runnable_stage(&run_id).unwrap();
    assert_eq!(
        stage_of(&f.daemon, &run_id, &stage.id).status,
        StageStatus::Queued
    );
    f.finish();
}

// ----------------------------------------------------------------------
// Heavy-job slots: one check at a time across plans (`max_heavy_jobs`).
// ----------------------------------------------------------------------

#[cfg(windows)]
pub(crate) const TWO_SECONDS: &str = "ping -n 3 127.0.0.1 >nul";
#[cfg(not(windows))]
pub(crate) const TWO_SECONDS: &str = "sleep 2";

/// An attempt of a new stage `title` bound to `agent` with no process.
pub(crate) fn named_attempt(
    daemon: &mut Daemon,
    run: &Run,
    title: &str,
    agent: &str,
) -> (String, AgentId) {
    let stage_id = add_stage(daemon, run, title);
    daemon.ensure_attempt(&run.id, &stage_id, None).unwrap();
    let attempt = daemon.active_attempt(&run.id, &stage_id).unwrap().unwrap();
    let agent = AgentId(agent.into());
    daemon
        .journal
        .append(&Event::AttemptStarted {
            attempt_id: attempt.id.clone(),
            agent_id: Some(agent.clone()),
            started_at: "1".into(),
            test_level: None,
        })
        .unwrap();
    (attempt.id, agent)
}

/// Apply finished checks until `done` holds (30 s at most).
pub(crate) fn settle_until(daemon: &mut Daemon, what: &str, done: impl Fn(&Daemon) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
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

pub(crate) fn check_of(daemon: &Daemon, id: &str) -> Check {
    daemon.journal.check(id).unwrap().unwrap()
}

#[test]
fn a_second_check_waits_for_the_heavy_slot_and_runs_once_the_first_exits() {
    let dir = Dir::new("heavy-wait");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (first, agent_1) = named_attempt(&mut daemon, &run, "build", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "e2e", "agent-2");
    daemon.serving = true;

    let holder = start(
        &mut daemon,
        &run,
        &first,
        &agent_1,
        None,
        &[TWO_SECONDS],
        None,
    )
    .unwrap();
    assert_eq!(holder.waiting_for, None);
    let waiting = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &["echo second"],
        None,
    )
    .unwrap();
    assert_eq!(waiting.status, CheckState::Running);
    let holder_text = waiting.waiting_for.clone().expect("waits for the slot");
    assert!(
        holder_text.starts_with(&format!(
            "the heavy-job slot of this PC (max_heavy_jobs 1) is in use ({}: stage 'build' (",
            holder.id
        )),
        "{holder_text}"
    );
    assert!(holder_text.contains("of plan \"checks\""), "{holder_text}");
    assert!(log_of(&waiting).contains(&format!(
        "# queued: {holder_text}; starts once a slot is free"
    )));
    // A waiting check is its worker's progress, and plan status says why.
    assert!(daemon.checks.busy_agent("agent-2"));
    let snapshot = daemon.snapshot().unwrap();
    let wait = snapshot
        .stage_waits
        .iter()
        .find(|wait| Some(&wait.stage_id) == waiting.stage_id.as_ref())
        .expect("the running stage waits");
    assert!(
        wait.wait_reason.starts_with(&format!(
            "check {} is queued: the heavy-job slot of this PC (max_heavy_jobs 1) is in use ({}: ",
            waiting.id, holder.id
        )) && wait.wait_reason.ends_with("; it starts by itself")
            && !wait.wait_reason.contains("one heavy job at a time"),
        "{}",
        wait.wait_reason
    );
    // Its status: progress, and the check names the holder.
    let status = daemon.check_status(Some(&waiting.id), None, None).unwrap();
    assert!(!status["progress"].is_null());
    assert_eq!(status["check"]["waiting_for"], holder_text.as_str());

    // The first exits: the second gets the slot and runs.
    settle_until(&mut daemon, "the second check", |daemon| {
        check_of(daemon, &waiting.id).status.finished()
    });
    assert_eq!(check_of(&daemon, &holder.id).status, CheckState::Pass);
    let ran = check_of(&daemon, &waiting.id);
    assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
    assert_eq!(ran.waiting_for, None);
    let log = log_of(&ran);
    assert!(log.contains("# heavy-job slot free: starting"), "{log}");
    assert!(log.contains("second"), "{log}");
    assert!(daemon.snapshot().unwrap().stage_waits.is_empty());

    // No limit (0): two checks run at once.
    let mut settings = daemon.journal.global_settings().unwrap();
    settings.max_heavy_jobs = 0;
    daemon.execute(Command::SettingsSet { settings }).unwrap();
    let a = start(
        &mut daemon,
        &run,
        &first,
        &agent_1,
        None,
        &[TWO_SECONDS],
        None,
    )
    .unwrap();
    let b = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &["echo b"],
        None,
    )
    .unwrap();
    assert_eq!((a.waiting_for, b.waiting_for), (None, None));
    settle_until(&mut daemon, "both checks", |daemon| {
        check_of(daemon, &a.id).status.finished() && check_of(daemon, &b.id).status.finished()
    });
}

/// The machine's memory for a check's memory gate: `free` GiB of commit
/// free under a 40 GiB limit, 8 GiB of RAM free.
fn memory_probe(daemon: &mut Daemon, free: &Arc<std::sync::atomic::AtomicU64>) {
    let free = Arc::clone(free);
    daemon.set_memory_status_probe(move || {
        Some(sambl_natives::memory::MemoryStatus {
            total_ram: 14 << 30,
            commit_limit: 40 << 30,
            commit_free: free.load(std::sync::atomic::Ordering::SeqCst) << 30,
            ram_free: 8 << 30,
        })
    });
}

#[test]
fn a_check_waits_for_memory_with_a_slot_free_and_starts_once_it_fits() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = Dir::new("memory-wait");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let mut settings = daemon.journal.global_settings().unwrap();
    settings.check_memory_estimate_mb = Some(4096);
    daemon.execute(Command::SettingsSet { settings }).unwrap();
    let free = Arc::new(AtomicU64::new(3));
    memory_probe(&mut daemon, &free);
    // A held check starts once memory stayed free this long.
    daemon.memory.settle = Some(Duration::from_millis(300));
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (first, agent_1) = named_attempt(&mut daemon, &run, "build", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "e2e", "agent-2");
    daemon.serving = true;

    // 3 GiB free, the 2 GiB heavy floor (1.5 GiB for the daemon, 512 MiB
    // for agents) + 4 GiB for a check needed, and another worker runs that
    // may free some: queued though the slot is free.
    let held = start(
        &mut daemon,
        &run,
        &first,
        &agent_1,
        None,
        &["echo held"],
        None,
    )
    .unwrap();
    let reason = held.waiting_for.clone().expect("held for memory");
    assert_eq!(
        reason,
        "waiting: memory, 3.0 GiB free, 6.0 GiB needed (2.0 GiB heavy floor + 4.0 GiB for a check); it starts by itself once that is free"
    );
    assert!(log_of(&held).contains(&format!("# queued: {reason}\n")));
    let status = daemon.check_status(Some(&held.id), None, None).unwrap();
    assert_eq!(status["check"]["waiting_for"], reason.as_str());
    // Each round looks again; while short it stays, its first numbers kept.
    free.store(5, Ordering::SeqCst);
    for _ in 0..3 {
        daemon.apply_check_results().unwrap();
    }
    assert_eq!(
        check_of(&daemon, &held.id).waiting_for,
        Some(reason.clone())
    );
    assert!(daemon.checks.busy_agent("agent-1"));

    // Enough free: it gets the slot and runs.
    free.store(8, Ordering::SeqCst);
    settle_until(&mut daemon, "the held check", |daemon| {
        check_of(daemon, &held.id).status.finished()
    });
    let ran = check_of(&daemon, &held.id);
    assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
    assert_eq!(ran.waiting_for, None);
    assert!(log_of(&ran).contains("# heavy-job slot free: starting"));

    // Short again. Worker 2's check waits while worker 1 runs; once
    // worker 1 waits for a check too, nothing that could free memory
    // runs, but a check would start under its estimate (1 GiB above the
    // floor for 4 GiB): it waits all the same (check-405578 started
    // anyway and was refused memory three times).
    free.store(3, Ordering::SeqCst);
    let second_check = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &[TWO_SECONDS],
        None,
    )
    .unwrap();
    assert!(second_check
        .waiting_for
        .as_deref()
        .is_some_and(|reason| reason.starts_with("waiting: memory, 3.0 GiB free")));
    let first_check = start(
        &mut daemon,
        &run,
        &first,
        &agent_1,
        None,
        &["echo again"],
        None,
    )
    .unwrap();
    assert!(first_check.waiting_for.is_some());
    for _ in 0..3 {
        daemon.apply_check_results().unwrap();
    }
    // Neither starts: worker 2's waits for memory, and worker 1's, as big,
    // does not fit to pass it and says so with its own numbers.
    for (id, waits) in [
        (&second_check.id, "waiting: memory, 3.0 GiB free"),
        (
            &first_check.id,
            "waiting: memory, 3.0 GiB free, 6.0 GiB needed (2.0 GiB heavy floor + 4.0 GiB for a check)",
        ),
    ] {
        let check = check_of(&daemon, id);
        assert_eq!(check.status, CheckState::Running);
        assert!(
            check
                .waiting_for
                .as_deref()
                .is_some_and(|reason| reason.starts_with(waits)),
            "{id}: {:?}\n{}",
            check.waiting_for,
            log_of(&check)
        );
        assert!(check.results.is_empty(), "{}", log_of(&check));
    }
    free.store(8, Ordering::SeqCst);
    settle_until(&mut daemon, "both checks", |daemon| {
        check_of(daemon, &first_check.id).status.finished()
            && check_of(daemon, &second_check.id).status.finished()
    });
    assert_eq!(check_of(&daemon, &first_check.id).status, CheckState::Pass);
    assert_eq!(check_of(&daemon, &second_check.id).status, CheckState::Pass);
}

/// A fake queue for `queue_turns`: each check with the free memory it
/// needs (MiB), `lent` ones with whether their memory fits; `free` MiB are
/// free. Returns the turns and whom it asked about memory.
fn turns_of(
    queue: &[(&str, u64, Option<bool>)],
    slots: usize,
    free: u64,
    reserve: crate::checks::Reserve<'_>,
) -> (Vec<crate::checks::Turn>, Vec<String>) {
    let ids: Vec<(String, Option<bool>)> = queue
        .iter()
        .map(|(id, _, lent)| (id.to_string(), *lent))
        .collect();
    let mut asked = Vec::new();
    let turns = crate::checks::queue_turns::<()>(&ids, slots, reserve, |id| {
        asked.push(id.to_string());
        let need = queue.iter().find(|(check, _, _)| *check == id).unwrap().1;
        Ok((need > free).then(|| format!("waiting: memory, {free} free, {need} needed")))
    })
    .unwrap();
    (turns, asked)
}

#[test]
fn a_small_check_that_fits_passes_a_big_one_waiting_for_memory() {
    use crate::checks::{Reserve, Turn};
    // check-409289 waited for 5.3 GiB with 5.1 free; a 3-minute render
    // needing 4 GiB waited behind it for 75 min.
    let (turns, asked) = turns_of(
        &[("check-1", 5300, None), ("check-2", 4000, None)],
        1,
        5100,
        Reserve::Off,
    );
    assert_eq!(
        turns,
        [
            Turn::Memory("waiting: memory, 5100 free, 5300 needed".into()),
            Turn::Start
        ]
    );
    assert_eq!(asked, ["check-1", "check-2"]);
    // Nothing waits for memory: first come, first served for the slot.
    let (turns, asked) = turns_of(
        &[("check-1", 3000, None), ("check-2", 2000, None)],
        1,
        5100,
        Reserve::Off,
    );
    assert_eq!(turns, [Turn::Start, Turn::Slot]);
    assert_eq!(asked, ["check-1"], "no slot left to ask about");
    // Every slot taken: no one is asked, all wait for a slot.
    let (turns, asked) = turns_of(&[("check-1", 10, None)], 0, 5100, Reserve::Off);
    assert_eq!((turns, asked.len()), (vec![Turn::Slot], 0));
}

#[test]
fn checks_that_do_not_fit_keep_their_order() {
    use crate::checks::{Reserve, Turn};
    let memory =
        |free: u64, need: u64| Turn::Memory(format!("waiting: memory, {free} free, {need} needed"));
    // Neither later check fits: both wait for memory for themselves, in
    // order; the one that fits passes all of them.
    let (turns, _) = turns_of(
        &[
            ("check-1", 6000, None),
            ("check-2", 5500, None),
            ("check-3", 1000, None),
            ("check-4", 900, None),
        ],
        1,
        5000,
        Reserve::Off,
    );
    assert_eq!(
        turns,
        [
            memory(5000, 6000),
            memory(5000, 5500),
            Turn::Start,
            Turn::Slot
        ]
    );
    // Once memory frees, the first in line goes first, not a smaller one.
    let (turns, _) = turns_of(
        &[("check-1", 6000, None), ("check-2", 1000, None)],
        1,
        7000,
        Reserve::Off,
    );
    assert_eq!(turns, [Turn::Start, Turn::Slot]);
    // Two slots (dec-405685: nothing built for them, but nothing assumes
    // one): both small ones pass, a third waits for a slot.
    let (turns, _) = turns_of(
        &[
            ("check-1", 6000, None),
            ("check-2", 1000, None),
            ("check-3", 1000, None),
            ("check-4", 1000, None),
        ],
        2,
        5000,
        Reserve::Off,
    );
    assert_eq!(
        turns,
        [memory(5000, 6000), Turn::Start, Turn::Start, Turn::Slot]
    );
}

#[test]
fn the_reserve_stops_new_checks_passing_and_its_check_still_starts() {
    use crate::checks::{Reserve, Turn};
    let queue = [
        ("check-1", 6000, None),
        ("check-2", 1000, None),
        ("check-3", 900, None),
    ];
    // Reserved: the later checks are not even asked.
    let (turns, asked) = turns_of(&queue, 1, 5000, Reserve::Of("check-1"));
    assert_eq!(
        turns,
        [
            Turn::Memory("waiting: memory, 5000 free, 6000 needed".into()),
            Turn::Reserve,
            Turn::Reserve
        ]
    );
    assert_eq!(asked, ["check-1"]);
    // Memory frees: it starts, and the others are first come, first served.
    let (turns, _) = turns_of(&queue, 1, 6000, Reserve::Of("check-1"));
    assert_eq!(turns, [Turn::Start, Turn::Slot, Turn::Slot]);
    // check_reserve_minutes 0: no check ever passes.
    let (turns, asked) = turns_of(&queue, 1, 5000, Reserve::Always);
    assert_eq!(turns[1..], [Turn::Reserve, Turn::Reserve]);
    assert_eq!(asked, ["check-1"]);
    // A check that started waiting for memory later, ahead of the
    // reserve's check, does not take the reserve from it: its check is
    // still asked, the rest wait behind it.
    let (turns, asked) = turns_of(
        &[
            ("check-5", 0, Some(false)),
            ("check-1", 6000, None),
            ("check-2", 1000, None),
        ],
        1,
        7000,
        Reserve::Of("check-1"),
    );
    assert_eq!(turns, [Turn::Lent, Turn::Start, Turn::Slot]);
    assert_eq!(asked, ["check-1"]);
}

#[test]
fn a_started_check_waiting_for_memory_lends_its_slot_and_gets_it_back_first() {
    use crate::checks::{Reserve, Turn};
    // check-409289's retry waited for memory with the only slot: lent, a
    // check that fits runs in it.
    let (turns, _) = turns_of(
        &[("check-1", 0, Some(false)), ("check-2", 4000, None)],
        1,
        5100,
        Reserve::Off,
    );
    assert_eq!(turns, [Turn::Lent, Turn::Start]);
    // Its memory fits: it gets the next slot before any new check.
    let (turns, asked) = turns_of(
        &[("check-1", 0, Some(true)), ("check-2", 4000, None)],
        1,
        8000,
        Reserve::Off,
    );
    assert_eq!(turns, [Turn::Start, Turn::Slot]);
    assert!(asked.is_empty(), "its own ask decides its memory");
    let (turns, _) = turns_of(
        &[("check-1", 0, Some(true)), ("check-2", 4000, None)],
        0,
        8000,
        Reserve::Off,
    );
    assert_eq!(turns, [Turn::Slot, Turn::Slot]);
}

/// The 409289 command: committed 3.2 GiB (its estimate 4 GiB).
const BIG: &str = "echo big";

#[test]
fn a_check_that_fits_passes_one_waiting_for_memory_until_that_one_holds_the_reserve() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = Dir::new("backfill");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let mut settings = daemon.journal.global_settings().unwrap();
    settings.check_reserve_minutes = Some(5);
    daemon.execute(Command::SettingsSet { settings }).unwrap();
    let free = Arc::new(AtomicU64::new(4));
    memory_probe(&mut daemon, &free);
    // The reserve counts awake time: this clock only moves when told.
    let clock = Arc::new(AtomicU64::new(1_000_000));
    daemon.checks.awake = {
        let clock = Arc::clone(&clock);
        crate::awake::AwakeClock::fake(move || clock.load(Ordering::SeqCst))
    };
    daemon.memory.settle = Some(Duration::ZERO);
    let run = plan(&mut daemon, &root, TestingSettings::default());
    daemon.record_command_peak(&run.id, BIG, 3276 << 20);
    const LIGHT: &str = "echo light";
    daemon.record_command_peak(&run.id, LIGHT, 200 << 20);
    let mut workers = ["big", "small", "third", "fourth", "lint"]
        .iter()
        .enumerate()
        .map(|(at, title)| named_attempt(&mut daemon, &run, title, &format!("agent-{at}")))
        .collect::<Vec<_>>()
        .into_iter();
    let mut next = || workers.next().unwrap();
    daemon.serving = true;
    let mut check = |daemon: &mut Daemon, commands: &[&str]| {
        let (attempt, agent) = next();
        start(daemon, &run, &attempt, &agent, None, commands, None).unwrap()
    };

    // 4 GiB free: the big check needs the 2 GiB heavy floor + 4 GiB.
    let big = check(&mut daemon, &[BIG]);
    let big_wait = big.waiting_for.clone().expect("waits for memory");
    assert_eq!(
        big_wait,
        "waiting: memory, 4.0 GiB free, 6.0 GiB needed (2.0 GiB heavy floor + 4.0 GiB for a check); it starts by itself once that is free"
    );
    // A smaller one (2 GiB for an unknown command) fits, and the slot is
    // free: it passes the big one.
    let small = check(&mut daemon, &[UNTIL_CANCELLED]);
    settle_until(&mut daemon, "the small check", |daemon| {
        check_of(daemon, &small.id).waiting_for.is_none()
    });
    let log = log_of(&check_of(&daemon, &small.id));
    assert!(
        log.contains(&format!(
            "# heavy-job slot free: starting ahead of {}, which waits for memory (this check fits now)",
            big.id
        )),
        "{log}"
    );
    assert_eq!(
        check_of(&daemon, &big.id).waiting_for,
        Some(big_wait.clone())
    );
    // A third one waits for the slot the small one holds.
    let third = check(&mut daemon, &[BIG]);
    daemon.apply_check_results().unwrap();
    let slot = check_of(&daemon, &third.id).waiting_for.unwrap();
    assert!(
        slot.starts_with(&format!(
            "the heavy-job slot of this PC (max_heavy_jobs 1) is in use ({}: stage 'small'",
            small.id
        )),
        "{slot}"
    );
    daemon
        .execute(Command::CheckCancel {
            check_id: small.id.clone(),
            by: None,
        })
        .unwrap();
    settle_until(&mut daemon, "the cancel", |daemon| {
        check_of(daemon, &small.id).status.finished()
    });
    // The slot is free; the third does not fit either: it keeps its place
    // and names its own memory.
    daemon.apply_check_results().unwrap();
    assert_eq!(
        check_of(&daemon, &third.id).waiting_for,
        Some(big_wait.clone())
    );
    assert_eq!(check_of(&daemon, &big.id).status, CheckState::Running);

    // Five minutes (awake): the big one holds the reserve, and says so.
    clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    daemon.apply_check_results().unwrap();
    let reserved = check_of(&daemon, &big.id).waiting_for.unwrap();
    let since = reserved
        .strip_prefix(&format!("{big_wait}; reserved since "))
        .and_then(|rest| rest.strip_suffix(" UTC, no new checks pass it"))
        .unwrap_or_else(|| panic!("{reserved}"));
    assert_eq!(since.len(), 5, "HH:MM: {reserved}");
    assert!(log_of(&check_of(&daemon, &big.id)).contains(&format!("# queued: {reserved}\n")));
    let behind = format!(
        "waiting: the reserve of {}, which waits for memory: reserved since {since} UTC, no new check passes it until it starts",
        big.id
    );
    assert_eq!(
        check_of(&daemon, &third.id).waiting_for,
        Some(behind.clone())
    );
    // Neither a check that would fit nor a light one passes it now.
    let fourth = check(&mut daemon, &["echo fourth"]);
    let light = check(&mut daemon, &[LIGHT]);
    for _ in 0..3 {
        daemon.apply_check_results().unwrap();
    }
    for waiting in [&fourth, &light] {
        let now = check_of(&daemon, &waiting.id);
        assert_eq!(now.waiting_for, Some(behind.clone()), "{}", log_of(&now));
        assert!(now.results.is_empty());
        assert!(log_of(&now).contains(&format!("# queued: {behind}\n")));
    }

    // Memory frees: the big one starts, then the rest in turn.
    free.store(16, Ordering::SeqCst);
    settle_until(&mut daemon, "every check", |daemon| {
        [&big, &third, &fourth, &light]
            .iter()
            .all(|check| check_of(daemon, &check.id).status.finished())
    });
    for ran in [&big, &third, &fourth, &light] {
        let ran = check_of(&daemon, &ran.id);
        assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
        assert_eq!(ran.waiting_for, None);
    }
    let finished = |check: &Check| {
        check_of(&daemon, &check.id)
            .finished_at
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    assert!(finished(&big) <= finished(&third));
}

#[test]
fn a_check_whose_next_command_waits_for_memory_lends_its_slot() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = Dir::new("lend-slot");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let free = Arc::new(AtomicU64::new(8));
    memory_probe(&mut daemon, &free);
    daemon.memory.settle = Some(Duration::from_millis(300));
    let run = plan(&mut daemon, &root, TestingSettings::default());
    daemon.record_command_peak(&run.id, BIG, 3276 << 20);
    let (first, agent_1) = named_attempt(&mut daemon, &run, "suite", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "render", "agent-2");
    daemon.serving = true;

    // 8 GiB free: the check starts; then only 5 are, short of the heavy
    // floor + 4 GiB its second command needs (check-409289's retry).
    let suite = start(
        &mut daemon,
        &run,
        &first,
        &agent_1,
        None,
        &[TWO_SECONDS, BIG],
        None,
    )
    .unwrap();
    assert_eq!(suite.waiting_for, None);
    free.store(5, Ordering::SeqCst);
    settle_until(&mut daemon, "the suite's memory wait", |daemon| {
        log_of(&check_of(daemon, &suite.id)).contains("it lends its heavy-job slot")
    });
    assert!(check_of(&daemon, &suite.id)
        .waiting_for
        .is_some_and(|wait| wait.starts_with("waiting: memory, 5.0 GiB free, 6.0 GiB needed")));
    // A render that fits (2 GiB for an unknown command) runs in the lent
    // slot meanwhile instead of waiting behind it.
    let render = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &["echo render"],
        None,
    )
    .unwrap();
    settle_until(&mut daemon, "the render", |daemon| {
        check_of(daemon, &render.id).status.finished()
    });
    let ran = check_of(&daemon, &render.id);
    assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
    assert!(
        log_of(&ran).contains(&format!("starting ahead of {}", suite.id)),
        "{}",
        log_of(&ran)
    );
    let waiting = check_of(&daemon, &suite.id);
    assert_eq!(waiting.status, CheckState::Running);
    // Its second command has not run (results are journaled at its end).
    assert!(
        !log_of(&waiting).contains(&format!("$ {BIG}")),
        "{}",
        log_of(&waiting)
    );

    // Its memory fits again: it takes the slot back and finishes.
    free.store(8, Ordering::SeqCst);
    settle_until(&mut daemon, "the suite", |daemon| {
        check_of(daemon, &suite.id).status.finished()
    });
    let done = check_of(&daemon, &suite.id);
    let log = log_of(&done);
    assert_eq!(done.status, CheckState::Pass, "{log}");
    assert_eq!(done.results.len(), 2);
    assert_eq!(done.waiting_for, None);
    assert!(log.contains("# memory free for long enough after"), "{log}");
    assert!(!daemon.checks.running_any(), "the slot is free again");
}

/// Fails the first time (after two seconds), passes once its marker exists.
#[cfg(windows)]
const FAILS_ONCE: &str =
    "if exist oom.marker (exit /b 0) else (type nul > oom.marker & ping -n 3 127.0.0.1 >nul & exit /b 1)";
#[cfg(not(windows))]
const FAILS_ONCE: &str =
    "if [ -e oom.marker ]; then exit 0; else touch oom.marker; sleep 2; exit 1; fi";

#[cfg(windows)]
const FAILS_SLOWLY: &str = "ping -n 3 127.0.0.1 >nul & exit /b 1";
#[cfg(not(windows))]
const FAILS_SLOWLY: &str = "sleep 2; exit 1";

#[test]
fn a_command_refused_memory_near_the_floor_queues_for_memory_and_runs_again() {
    use std::sync::atomic::AtomicU64;
    let dir = Dir::new("oom-retry");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let free = Arc::new(AtomicU64::new(8));
    memory_probe(&mut daemon, &free);
    daemon.memory.settle = Some(Duration::from_millis(300));
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (attempt, agent) = named_attempt(&mut daemon, &run, "build", "agent-1");
    daemon.serving = true;

    // A process of the check is refused memory at 1 GiB while 1 GiB is
    // free (under the 2 GiB heavy floor): the command fails, but the
    // check waits until memory stayed free for the settle time and runs it
    // again instead of failing.
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[FAILS_ONCE],
        None,
    )
    .unwrap();
    daemon
        .memory
        .fake_check_hit(&check.id, 1 << 30, Some(1 << 30));
    settle_until(&mut daemon, "the retried check", |daemon| {
        check_of(daemon, &check.id).status.finished()
    });
    let ran = check_of(&daemon, &check.id);
    assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
    let log = log_of(&ran);
    assert!(
        log.contains("so this check waits until the free commit covers the heavy floor plus 1.")
            && log.contains(
                " GiB for this command, long enough to hold, and runs it again (retry 1 of 2)"
            ),
        "{log}"
    );
    // Not re-admitted at once: it waited for the settle time.
    assert!(
        log.contains("free for 0 s of the 1 s it must stay free before it starts"),
        "{log}"
    );
    assert!(log.contains("# memory free for long enough after"), "{log}");
    assert!(log.contains("running it again"), "{log}");
    assert!(!log.contains("after 0 s: running it again"), "{log}");
    assert_eq!(ran.results.len(), 1);

    // Refused at its own cap with plenty free: the code's fault, it fails.
    let failing = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[FAILS_SLOWLY],
        None,
    )
    .unwrap();
    daemon
        .memory
        .fake_check_hit(&failing.id, 64 << 30, Some(8 << 30));
    settle_until(&mut daemon, "the failing check", |daemon| {
        check_of(daemon, &failing.id).status.finished()
    });
    let ran = check_of(&daemon, &failing.id);
    assert_eq!(ran.status, CheckState::Fail, "{}", log_of(&ran));
    assert!(!log_of(&ran).contains("runs it again"));
}

#[test]
fn a_command_refused_memory_again_after_its_retry_fails_for_the_environment() {
    use std::sync::atomic::AtomicU64;
    let dir = Dir::new("oom-again");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let free = Arc::new(AtomicU64::new(8));
    memory_probe(&mut daemon, &free);
    daemon.memory.settle = Some(Duration::from_millis(300));
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (attempt, agent) = named_attempt(&mut daemon, &run, "build", "agent-1");
    daemon.serving = true;

    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[FAILS_SLOWLY],
        None,
    )
    .unwrap();
    daemon
        .memory
        .fake_check_hit(&check.id, 1 << 30, Some(1 << 30));
    settle_until(&mut daemon, "the retry", |daemon| {
        log_of(&check_of(daemon, &check.id)).contains("running it again")
    });
    // The retry is refused memory the same way: no third run.
    daemon
        .memory
        .fake_check_hit(&check.id, 1 << 30, Some(1 << 30));
    settle_until(&mut daemon, "the failed check", |daemon| {
        check_of(daemon, &check.id).status.finished()
    });
    let ran = check_of(&daemon, &check.id);
    let log = log_of(&ran);
    assert_eq!(ran.status, CheckState::Fail, "{log}");
    assert!(log.contains("(retry 1 of 2)"), "{log}");
    assert!(!log.contains("(retry 2 of 2)"), "{log}");
    let why = "not enough memory on this PC (the machine's, not the code's): `node.exe` was refused memory at its 1.0 GiB limit";
    let detail = ran.results[0].detail.as_deref().unwrap_or_default();
    assert!(detail.contains(why), "{detail}");
    assert!(
        detail.contains("with 1.0 GiB commit free; heavy work keeps 2.0 GiB free; it ran 2 times"),
        "{detail}"
    );
    assert!(
        ran.memory_limit_hit
            .as_deref()
            .is_some_and(|hit| hit.starts_with(why)),
        "{:?}",
        ran.memory_limit_hit
    );
    // A command the machine refused memory leaves no peak to learn from.
    assert_eq!(ran.results[0].peak_commit, None);
}

#[test]
fn each_command_waits_for_memory_before_it_starts() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = Dir::new("command-gate");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let free = Arc::new(AtomicU64::new(8));
    memory_probe(&mut daemon, &free);
    daemon.memory.settle = Some(Duration::from_millis(300));
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (attempt, agent) = named_attempt(&mut daemon, &run, "build", "agent-1");
    daemon.serving = true;

    // Enough for the check when it starts; gone while its first command
    // runs: the second waits (2 GiB heavy floor + 2 GiB for an unknown
    // command), keeping its slot, and starts once memory stayed free.
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[TWO_SECONDS, "echo second"],
        None,
    )
    .unwrap();
    assert_eq!(check.waiting_for, None);
    free.store(3, Ordering::SeqCst);
    // The job logs the wait once the daemon's answer reaches it, a little
    // after the daemon showed it.
    settle_until(&mut daemon, "the second command's wait", |daemon| {
        let check = check_of(daemon, &check.id);
        check.waiting_for.is_some() && log_of(&check).contains("\n# waiting: memory")
    });
    let waiting = check_of(&daemon, &check.id);
    assert_eq!(
        waiting.waiting_for.as_deref(),
        Some("waiting: memory, 3.0 GiB free, 4.0 GiB needed (2.0 GiB heavy floor + 2.0 GiB for a check command); it starts by itself once that is free")
    );
    assert!(
        log_of(&waiting).contains("\n# waiting: memory, 3.0 GiB free, 4.0 GiB needed"),
        "{}",
        log_of(&waiting)
    );
    free.store(8, Ordering::SeqCst);
    settle_until(&mut daemon, "the check", |daemon| {
        check_of(daemon, &check.id).status.finished()
    });
    let ran = check_of(&daemon, &check.id);
    let log = log_of(&ran);
    assert_eq!(ran.status, CheckState::Pass, "{log}");
    assert_eq!(ran.waiting_for, None);
    assert!(log.contains("# memory free for long enough after"), "{log}");
    assert_eq!(ran.results.len(), 2);

    // Short for longer than the check's time limit: it fails for the
    // environment, not the code, and the command never runs.
    let short = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[TWO_SECONDS, "echo never"],
        Some(5),
    )
    .unwrap();
    assert_eq!(short.waiting_for, None);
    free.store(3, Ordering::SeqCst);
    settle_until(&mut daemon, "the short check", |daemon| {
        check_of(daemon, &short.id).status.finished()
    });
    let ran = check_of(&daemon, &short.id);
    let log = log_of(&ran);
    assert_eq!(ran.status, CheckState::Fail, "{log}");
    assert_eq!(ran.failing_command.as_deref(), Some("echo never"));
    assert!(
        log.contains(
            "# not run: not enough memory on this PC (the machine's, not the code's): waited "
        ),
        "{log}"
    );
    assert!(
        log.contains("as long as the check's time limit; last waiting: memory, 3.0 GiB free"),
        "{log}"
    );
    assert!(!log.contains("\nnever"), "{log}");
}

#[test]
fn a_light_check_takes_no_heavy_slot_and_waits_only_for_the_commit_floor() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = Dir::new("light-check");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let free = Arc::new(AtomicU64::new(8));
    memory_probe(&mut daemon, &free);
    daemon.memory.settle = Some(Duration::from_millis(300));
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (first, agent_1) = named_attempt(&mut daemon, &run, "build", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "lint", "agent-2");
    daemon.serving = true;
    // Light by its history: it peaked at 200 MiB (estimate 256 MiB).
    const LIGHT: &str = "echo light";
    daemon.record_command_peak(&run.id, LIGHT, 200 << 20);

    // A heavy check holds the only heavy-job slot.
    let heavy = start(&mut daemon, &run, &first, &agent_1, None, &[SLOW], None).unwrap();
    assert_eq!(heavy.waiting_for, None);
    // 2 GiB free: no heavy check would start (2 GiB heavy floor plus its
    // estimate), but the commit floor (1.5 GiB) plus 256 MiB fits: the
    // light check starts at once, without the slot.
    free.store(2, Ordering::SeqCst);
    let light = start(&mut daemon, &run, &second, &agent_2, None, &[LIGHT], None).unwrap();
    assert_eq!(light.waiting_for, None);
    settle_until(&mut daemon, "the light check", |daemon| {
        check_of(daemon, &light.id).status.finished()
    });
    let ran = check_of(&daemon, &light.id);
    assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
    let log = log_of(&ran);
    // It says why it takes no slot, and never queued for one.
    assert!(
        log.contains("# its one command that runs is light (expected to commit at most 1.0 GiB): it takes no heavy-job slot and only waits for memory
"),
        "{log}"
    );
    assert!(
        !log.contains("queue") && !log.contains("slot free"),
        "{log}"
    );
    assert_eq!(
        check_of(&daemon, &heavy.id).status,
        CheckState::Running,
        "the heavy check still holds the slot"
    );

    // 1 GiB free: short of the commit floor plus its estimate, it waits
    // (not for the slot) and says how much it needs.
    free.store(1, Ordering::SeqCst);
    let short = start(&mut daemon, &run, &second, &agent_2, None, &[LIGHT], None).unwrap();
    let reason = short.waiting_for.clone().expect("held for memory");
    assert!(
        reason.starts_with("waiting: memory, 1.0 GiB free, ")
            && reason.contains(
                " needed (1.5 GiB commit floor + 256 MiB for a light check); it starts by itself once that is free"
            ),
        "{reason}"
    );
    for _ in 0..3 {
        daemon.apply_check_results().unwrap();
    }
    assert_eq!(check_of(&daemon, &short.id).waiting_for, Some(reason));
    free.store(2, Ordering::SeqCst);
    settle_until(&mut daemon, "the held light check", |daemon| {
        check_of(daemon, &short.id).status.finished()
    });
    let ran = check_of(&daemon, &short.id);
    let log = log_of(&ran);
    assert_eq!(ran.status, CheckState::Pass, "{log}");
    assert!(
        log.contains("# memory free: starting (light commands only, no heavy-job slot)"),
        "{log}"
    );
    assert_eq!(check_of(&daemon, &heavy.id).status, CheckState::Running);

    // A check with a heavy command is heavy: it waits for the slot.
    let mixed = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &[LIGHT, "echo heavy"],
        None,
    )
    .unwrap();
    assert!(
        mixed
            .waiting_for
            .as_deref()
            .is_some_and(|reason| reason.contains("heavy-job slot")),
        "{:?}",
        mixed.waiting_for
    );
    for id in [&heavy.id, &mixed.id] {
        daemon
            .execute(Command::CheckCancel {
                check_id: id.clone(),
                by: None,
            })
            .unwrap();
    }
    settle_until(&mut daemon, "the cancels", |daemon| {
        check_of(daemon, &heavy.id).status.finished()
            && check_of(daemon, &mixed.id).status.finished()
    });
}

#[test]
fn a_light_command_of_a_heavy_check_waits_only_for_the_commit_floor() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = Dir::new("light-command");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let free = Arc::new(AtomicU64::new(8));
    memory_probe(&mut daemon, &free);
    daemon.memory.settle = Some(Duration::from_millis(300));
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (attempt, agent) = named_attempt(&mut daemon, &run, "build", "agent-1");
    daemon.serving = true;
    const LIGHT: &str = "echo light";
    daemon.record_command_peak(&run.id, LIGHT, 200 << 20);

    // Its heavy first command starts with memory for it; then 2 GiB is
    // free: a heavy second command would wait (2 GiB heavy floor + 2 GiB),
    // the light one runs at once.
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[TWO_SECONDS, LIGHT],
        None,
    )
    .unwrap();
    assert_eq!(check.waiting_for, None);
    free.store(2, Ordering::SeqCst);
    settle_until(&mut daemon, "the check", |daemon| {
        check_of(daemon, &check.id).status.finished()
    });
    let ran = check_of(&daemon, &check.id);
    let log = log_of(&ran);
    assert_eq!(ran.status, CheckState::Pass, "{log}");
    assert!(!log.contains("waiting: memory"), "{log}");
    assert_eq!(ran.results.len(), 2);
}

#[test]
fn a_check_step_records_its_peak_and_the_next_estimate_follows_it() {
    let dir = Dir::new("peak-estimate");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (attempt, agent) = named_attempt(&mut daemon, &run, "build", "agent-1");
    let command = "echo peak";
    // No history: the default.
    assert_eq!(
        daemon.command_estimate(&run.id, command, false, 0).unwrap(),
        Some(DEFAULT_CHECK_MEMORY_ESTIMATE_MB << 20)
    );
    let check = start(&mut daemon, &run, &attempt, &agent, None, &[command], None).unwrap();
    settle_until(&mut daemon, "the check", |daemon| {
        check_of(daemon, &check.id).status.finished()
    });
    let ran = check_of(&daemon, &check.id);
    assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
    // Set to 0: checks never wait.
    let set = |daemon: &mut Daemon, mb: Option<u64>| {
        let mut settings = daemon.journal.global_settings().unwrap();
        settings.check_memory_estimate_mb = mb;
        daemon.execute(Command::SettingsSet { settings }).unwrap();
    };
    set(&mut daemon, Some(0));
    assert_eq!(
        daemon.command_estimate(&run.id, command, false, 0).unwrap(),
        None
    );
    set(&mut daemon, Some(3072));
    assert_eq!(
        daemon.command_estimate(&run.id, command, false, 0).unwrap(),
        Some(3 << 30)
    );
    set(&mut daemon, None);
    if cfg!(windows) {
        let peak = ran.results[0].peak_commit.expect("a peak on Windows");
        assert!(peak > 0);
        // From now on: its peak times 1.25, at least 256 MiB.
        assert_eq!(
            daemon.command_estimate(&run.id, command, false, 0).unwrap(),
            Some(crate::memory::estimate_for(&[peak], 0, 0))
        );
        // Read back from the journal by the next daemon.
        drop(daemon);
        let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
        daemon.interrupt_checks().unwrap();
        assert_eq!(
            daemon.command_estimate(&run.id, command, false, 0).unwrap(),
            Some(crate::memory::estimate_for(&[peak], 0, 0))
        );
    }
}

#[test]
fn a_started_check_keeps_its_slot_until_its_last_command_while_another_waits() {
    let dir = Dir::new("heavy-turns");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (first, agent_1) = named_attempt(&mut daemon, &run, "suite", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "lint", "agent-2");
    daemon.serving = true;

    let suite = start(
        &mut daemon,
        &run,
        &first,
        &agent_1,
        None,
        &[TWO_SECONDS, TWO_SECONDS, "echo suite-done"],
        None,
    )
    .unwrap();
    let lint = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &["echo lint-done"],
        None,
    )
    .unwrap();
    let holder = lint.waiting_for.clone().expect("the lint waits");
    assert!(holder.contains(&suite.id), "{holder}");

    // The suite runs all three commands without a pause; the lint starts
    // only once it is done (booking's check-370960 waited 56 min for 17 min
    // of work while it gave its slot up after every command).
    settle_until(&mut daemon, "the lint", |daemon| {
        check_of(daemon, &lint.id).status.finished()
    });
    let done = check_of(&daemon, &suite.id);
    assert_eq!(done.status, CheckState::Pass, "{}", log_of(&done));
    assert_eq!(done.results.len(), 3);
    let log = log_of(&done);
    assert!(log.contains("suite-done"), "{log}");
    for gone in [
        "commands done",
        "gives its slot up",
        "queues again",
        "waiting for a slot again",
    ] {
        assert!(!log.contains(gone), "{gone}: {log}");
    }
    let ran = check_of(&daemon, &lint.id);
    assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
    assert_eq!(ran.waiting_for, None);
    // It started after the suite ended.
    let at = |text: &str| text.parse::<u64>().unwrap();
    let lint_log = log_of(&ran);
    assert!(
        lint_log.contains("# heavy-job slot free: starting"),
        "{lint_log}"
    );
    assert!(
        at(done.finished_at.as_deref().unwrap()) <= at(ran.finished_at.as_deref().unwrap()),
        "{done:?}\n{ran:?}"
    );
    assert!(
        lint_log.contains(&format!("# queued: {holder}; starts once a slot is free")),
        "{lint_log}"
    );
}

#[test]
fn a_check_cancelled_while_it_waits_for_a_slot_ends_cancelled_and_the_holder_carries_on() {
    let dir = Dir::new("heavy-turns-cancel");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (first, agent_1) = named_attempt(&mut daemon, &run, "suite", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "build", "agent-2");
    daemon.serving = true;

    let suite = start(
        &mut daemon,
        &run,
        &first,
        &agent_1,
        None,
        &[TWO_SECONDS, "echo two"],
        None,
    )
    .unwrap();
    let build = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &[TWO_SECONDS],
        None,
    )
    .unwrap();
    assert!(build.waiting_for.is_some());
    daemon.cancel_check(&build.id, None).unwrap();
    settle_until(&mut daemon, "both checks", |daemon| {
        check_of(daemon, &suite.id).status.finished()
            && check_of(daemon, &build.id).status.finished()
    });
    assert_eq!(check_of(&daemon, &build.id).status, CheckState::Cancelled);
    assert!(log_of(&check_of(&daemon, &build.id)).contains("# cancelled while waiting for a slot"));
    let suite = check_of(&daemon, &suite.id);
    assert_eq!(suite.status, CheckState::Pass, "{}", log_of(&suite));
    assert_eq!(suite.results.len(), 2);
    assert!(!daemon.checks.running_any());
}

#[test]
fn an_ended_attempt_frees_its_slot_and_drops_its_waiting_check() {
    let dir = Dir::new("heavy-attempt-end");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (first, agent_1) = named_attempt(&mut daemon, &run, "build", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "test", "agent-2");
    let (third, agent_3) = named_attempt(&mut daemon, &run, "e2e", "agent-3");
    daemon.serving = true;

    let holder = start(&mut daemon, &run, &first, &agent_1, None, &[SLOW], None).unwrap();
    let next = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &["echo next"],
        None,
    )
    .unwrap();
    let last = start(
        &mut daemon,
        &run,
        &third,
        &agent_3,
        None,
        &["echo last"],
        None,
    )
    .unwrap();
    assert!(next.waiting_for.is_some() && last.waiting_for.is_some());

    // The third's attempt ends while it waits: cancelled, never run.
    let finish = |daemon: &mut Daemon, attempt: &str| {
        daemon
            .journal
            .append(&Event::AttemptFinished {
                attempt_id: attempt.into(),
                status: AttemptStatus::Cancelled,
                finished_at: "2".into(),
                exit_reason: None,
            })
            .unwrap();
    };
    finish(&mut daemon, &third);
    settle_until(&mut daemon, "the waiting check to end", |daemon| {
        check_of(daemon, &last.id).status.finished()
    });
    let dropped = check_of(&daemon, &last.id);
    assert_eq!(dropped.status, CheckState::Cancelled);
    assert!(dropped.results.is_empty());
    assert!(log_of(&dropped).contains("cancelled while waiting"));
    assert_eq!(check_of(&daemon, &holder.id).status, CheckState::Running);

    // The holder's attempt ends: its commands stop and the slot passes on.
    finish(&mut daemon, &first);
    let began = Instant::now();
    settle_until(&mut daemon, "the next check", |daemon| {
        check_of(daemon, &next.id).status.finished()
    });
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "the slow command was not stopped"
    );
    assert_eq!(check_of(&daemon, &holder.id).status, CheckState::Cancelled);
    assert_eq!(check_of(&daemon, &next.id).status, CheckState::Pass);
}

#[test]
fn a_restart_frees_the_heavy_slot() {
    let dir = Dir::new("heavy-restart");
    let path = dir.0.join("journal.db");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&path).unwrap();
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (first, agent_1) = named_attempt(&mut daemon, &run, "build", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "test", "agent-2");
    daemon.serving = true;
    let holder = start(&mut daemon, &run, &first, &agent_1, None, &[SLOW], None).unwrap();
    let waiting = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &["echo w"],
        None,
    )
    .unwrap();
    assert!(waiting.waiting_for.is_some());
    drop(daemon);

    // Both end as interrupted; the next check starts at once.
    let mut daemon = Daemon::open(&path).unwrap();
    for id in [&holder.id, &waiting.id] {
        assert_eq!(
            check_of(&daemon, id).status,
            CheckState::Interrupted,
            "{id}"
        );
    }
    let run = daemon.run_by_id(&run.id).unwrap();
    let (third, agent_3) = named_attempt(&mut daemon, &run, "after restart", "agent-3");
    daemon.serving = true;
    let fresh = start(
        &mut daemon,
        &run,
        &third,
        &agent_3,
        None,
        &["echo fresh"],
        None,
    )
    .unwrap();
    assert_eq!(fresh.waiting_for, None);
    settle_until(&mut daemon, "the fresh check", |daemon| {
        check_of(daemon, &fresh.id).status.finished()
    });
    assert_eq!(check_of(&daemon, &fresh.id).status, CheckState::Pass);
}

/// Changes a committed file and adds one in a new folder, as the e2e
/// scripts did when they wrote into docs/verification.
#[cfg(windows)]
const SCRIBBLE: &str = "echo scribbled> readme.md& mkdir shots& echo png> shots\\a.png";
#[cfg(not(windows))]
const SCRIBBLE: &str = "echo scribbled > readme.md; mkdir shots; echo png > shots/a.png";

/// Prints the command's `VERIFY_OUT` and writes a file into it.
#[cfg(windows)]
const SHOW_OUT: &str = "echo out=%VERIFY_OUT%& echo r> \"%VERIFY_OUT%\\results.json\"";
#[cfg(not(windows))]
const SHOW_OUT: &str = "echo out=$VERIFY_OUT; echo r > \"$VERIFY_OUT/results.json\"";

pub(crate) fn status_of(dir: &Path) -> String {
    git(dir, &["status", "--porcelain", "--untracked-files=all"])
}

#[test]
fn a_final_check_restores_what_its_commands_changed_so_land_goes_ahead() {
    let mut f = VerifyFixture::new("verify-scribble", SCRIBBLE, TestingSettings::default());
    let run_id = f.run.id.clone();
    // The base moved on: the Verify step's merge commit must stay.
    commit(&f.repo, "base.txt", "base\n", "base work");
    let base_tip = git(&f.repo, &["rev-parse", "main"]);
    let stage = f.run_verify();
    assert_eq!(stage.status, StageStatus::Done);
    let check = checks(&f.daemon).pop().unwrap();
    assert_eq!(check.status, CheckState::Pass, "{}", checks::report(&check));

    let worktree = plan_worktree(&f.daemon, &run_id);
    assert_eq!(status_of(&worktree), "", "the plan checkout is clean again");
    // (core.autocrlf may check it out with CRLF.)
    assert_eq!(
        std::fs::read_to_string(worktree.join("readme.md"))
            .unwrap()
            .trim_end(),
        "a"
    );
    assert!(!worktree.join("shots").exists());
    let branch = f.daemon.run_by_id(&run_id).unwrap().branches[0]
        .plan_branch
        .clone();
    git(
        &f.repo,
        &["merge-base", "--is-ancestor", &base_tip, &branch],
    );
    let note = check.checkout_changes.clone().unwrap_or_default();
    assert!(
        note.starts_with("restored 2 files the check commands changed: "),
        "{note}"
    );
    assert!(
        note.contains("readme.md") && note.contains("shots/a.png"),
        "{note}"
    );
    assert!(checks::report(&check).contains("Checkout: restored 2 files"));
    assert!(log_of(&check).contains("# checkout: restored 2 files"));

    // Land is not refused for uncommitted changes.
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    assert!(preview.repos[0].blocking.is_empty(), "{preview:?}");
    land(&mut f.daemon, &run_id);
    git(&f.repo, &["merge-base", "--is-ancestor", &branch, "main"]);
    f.finish();
}

#[test]
fn a_worker_check_names_what_its_commands_changed_and_touches_nothing() {
    let dir = Dir::new("worker-scribble");
    let repo = repo_in(&dir.0);
    commit(&repo, "other.txt", "other\n", "other");
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    // The worker's own edits, before the check.
    std::fs::write(repo.join("other.txt"), "worker edit\n").unwrap();
    std::fs::write(repo.join("notes.txt"), "worker notes\n").unwrap();
    #[cfg(windows)]
    let scribble = "echo scribbled> readme.md& echo new> made.txt";
    #[cfg(not(windows))]
    let scribble = "echo scribbled > readme.md; echo new > made.txt";

    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[SHOW_OUT, scribble, SHOW_OUT],
        None,
    )
    .unwrap();
    assert_eq!(check.status, CheckState::Pass, "{}", checks::report(&check));
    // Nothing undone: the worker's edits and the commands' changes stay.
    assert_eq!(
        std::fs::read_to_string(repo.join("other.txt")).unwrap(),
        "worker edit\n"
    );
    assert!(repo.join("notes.txt").exists());
    assert!(std::fs::read_to_string(repo.join("readme.md"))
        .unwrap()
        .starts_with("scribbled"));
    assert!(repo.join("made.txt").exists());
    let note = check.checkout_changes.clone().unwrap_or_default();
    assert!(
        note.starts_with("the check commands changed 2 files in the checkout (left as they are"),
        "{note}"
    );
    assert!(
        note.contains("readme.md") && note.contains("made.txt (new)"),
        "{note}"
    );
    assert!(
        !note.contains("other.txt") && !note.contains("notes.txt"),
        "{note}"
    );

    // Each command's VERIFY_OUT: a folder of its own outside the checkout,
    // gone with the check; the script wrote nothing into the checkout.
    let log = log_of(&check);
    let outs: Vec<PathBuf> = log
        .lines()
        .filter_map(|line| line.trim().strip_prefix("out="))
        .map(PathBuf::from)
        .collect();
    assert_eq!(outs.len(), 2, "{log}");
    assert_ne!(outs[0], outs[1]);
    for out in &outs {
        assert!(!out.starts_with(&repo), "{}", out.display());
        assert!(
            out.starts_with(dir.0.join("worktrees").join("sambl-checks")),
            "{}",
            out.display()
        );
        assert!(
            out.to_string_lossy().contains(&format!("{}-out", check.id)),
            "{}",
            out.display()
        );
        assert!(!out.exists(), "{} is removed with the check", out.display());
    }
    assert!(!repo.join("results.json").exists());
}

/// Prints the plan base a command gets, then what changed since it.
#[cfg(windows)]
const SHOW_BASE: &str = "echo base=%SAMBL_BASE%& git diff --name-only %SAMBL_BASE% HEAD";
#[cfg(not(windows))]
const SHOW_BASE: &str = "echo base=$SAMBL_BASE; git diff --name-only $SAMBL_BASE HEAD";

#[test]
fn a_verify_check_gets_the_merge_base_with_the_plan_base_branch() {
    let mut f = VerifyFixture::new("verify-base", SHOW_BASE, TestingSettings::default());
    // The base moved on: the Verify step merges it in, so it is not a change.
    commit(&f.repo, "base.txt", "base\n", "base work");
    let main = git(&f.repo, &["rev-parse", "main"]);
    let stage = f.run_verify();
    let check = checks(&f.daemon).pop().unwrap();
    let log = log_of(&check);
    assert_eq!(stage.status, StageStatus::Done, "{log}");
    assert!(
        log.contains(&format!(
            "# SAMBL_BASE={main} (merge-base of HEAD and main)"
        )),
        "{log}"
    );
    assert!(log.contains(&format!("base={main}")), "{log}");
    let listed: Vec<&str> = log.lines().map(str::trim).collect();
    assert!(listed.contains(&"work.txt"), "{log}");
    assert!(!listed.contains(&"base.txt"), "{log}");
    f.finish();
}

#[test]
fn a_check_with_no_plan_base_branch_leaves_the_variables_unset() {
    let dir = Dir::new("no-base");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    assert!(run.branches.is_empty());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    #[cfg(windows)]
    let none = "set SAMBL_BASE || echo no-base-vars";
    #[cfg(not(windows))]
    let none = "env | grep SAMBL_BASE || echo no-base-vars";
    let check = start(&mut daemon, &run, &attempt, &agent, None, &[none], None).unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert!(log.contains("no-base-vars"), "{log}");
    assert!(
        log.contains("# SAMBL_BASE is not set: the repo has no plan base branch"),
        "{log}"
    );
}

/// Prints the released commit a command gets, and an inherited one.
#[cfg(windows)]
const SHOW_RELEASED: &str = "echo released=%SAMBL_RELEASED% outer=%SAMBL_RELEASED_OUTER%";
#[cfg(not(windows))]
const SHOW_RELEASED: &str = "echo released=$SAMBL_RELEASED outer=${SAMBL_RELEASED_OUTER-unset}";

#[test]
fn checks_get_the_commit_of_the_repos_last_release() {
    std::env::set_var("SAMBL_RELEASED_OUTER", "outer-release");
    let dir = Dir::new("check-released");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    // Never released: unset, and no line for it.
    let before = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        Some(TestLevel::ChangeOnly),
        &[SHOW_RELEASED],
        None,
    )
    .unwrap();
    let log = log_of(&before);
    assert_eq!(before.status, CheckState::Pass, "{log}");
    assert!(!log.contains("# SAMBL_RELEASED"), "{log}");
    assert!(!log.contains("outer-release"), "{log}");

    let workspace = workspace_key(&run.root, &run.id);
    let commit = "0123456789abcdef0123456789abcdef01234567";
    daemon
        .record_release(
            &workspace,
            "",
            "main",
            "",
            commit,
            Some("feedfacefeedfacefeedfacefeedfacefeedface".into()),
            "brief-41",
        )
        .unwrap();
    let after = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        Some(TestLevel::ChangeOnly),
        &[SHOW_RELEASED],
        None,
    )
    .unwrap();
    let log = log_of(&after);
    assert_eq!(after.status, CheckState::Pass, "{log}");
    assert!(
        log.contains(&format!(
            "# SAMBL_RELEASED={commit} (last release, brief-41, just now)\n"
        )),
        "{log}"
    );
    assert!(
        log.lines().any(|line| line
            .trim()
            .starts_with(&format!("released={commit} outer="))),
        "{log}"
    );
    assert!(!log.contains("outer-release"), "{log}");
    std::env::remove_var("SAMBL_RELEASED_OUTER");
}

/// Prints the testing level a command gets.
#[cfg(windows)]
const SHOW_LEVEL: &str = "echo level=%SAMBL_CHECK_LEVEL%";
#[cfg(not(windows))]
const SHOW_LEVEL: &str = "echo level=$SAMBL_CHECK_LEVEL";

/// Whether `log` has the level line of the preamble and a command that
/// printed `level`.
fn shows_level(log: &str, level: &str) -> bool {
    log.contains(&format!("# SAMBL_CHECK_LEVEL={level}\n"))
        && log
            .lines()
            .any(|line| line.trim() == format!("level={level}"))
}

#[test]
fn attempt_checks_get_their_level_and_replace_an_inherited_one() {
    // A nested daemon's checks: the outer check's level never reaches them.
    std::env::set_var("SAMBL_CHECK_LEVEL", "outer-level");
    let dir = Dir::new("check-level");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    for level in [TestLevel::ChangeOnly, TestLevel::Affected] {
        let check = start(
            &mut daemon,
            &run,
            &attempt,
            &agent,
            Some(level),
            &[SHOW_LEVEL],
            None,
        )
        .unwrap();
        let log = log_of(&check);
        assert_eq!(check.status, CheckState::Pass, "{log}");
        assert_eq!(check.level, Some(level));
        assert!(shows_level(&log, level.as_str()), "{log}");
        assert!(!log.contains("outer-level"), "{log}");
    }
    // `--final` with given commands: no level of its own, so full.
    let (id, _, _) = daemon
        .start_attempt_check(
            &run.id,
            &attempt,
            &agent,
            None,
            true,
            vec![SHOW_LEVEL.to_string()],
            None,
            CheckWhere::Auto,
            CommandLimits::default(),
            false,
        )
        .unwrap();
    let check = daemon.journal.check(&id).unwrap().unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert_eq!(check.level, None);
    assert!(shows_level(&log, "full"), "{log}");
    std::env::remove_var("SAMBL_CHECK_LEVEL");
}

/// Check commands (and setup commands, same shell) run the real git, never
/// Git for Windows' launcher `<root>\cmd\git.exe`: every process the
/// launcher starts leaks a kernel token.
#[cfg(windows)]
#[test]
fn a_check_command_finds_the_real_git_first() {
    let dir = Dir::new("check-git");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &["where git"],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    let first = log
        .lines()
        .map(str::trim)
        .find(|line| line.to_ascii_lowercase().ends_with("git.exe"))
        .unwrap_or_else(|| panic!("no git found: {log}"));
    assert!(
        !first.to_ascii_lowercase().ends_with(r"\cmd\git.exe"),
        "{log}"
    );
    let git = sambl_natives::git::program();
    if git.is_absolute() {
        assert_eq!(Path::new(first), git, "{log}");
    }
}

#[test]
fn a_verify_plan_check_runs_at_the_full_level() {
    let mut f = VerifyFixture::new("verify-level", SHOW_LEVEL, TestingSettings::default());
    let stage = f.run_verify();
    let check = checks(&f.daemon).pop().unwrap();
    let log = log_of(&check);
    assert_eq!(stage.status, StageStatus::Done, "{log}");
    assert_eq!(check.purpose, CheckPurpose::FinalVerification);
    assert_eq!(check.level, None);
    assert!(shows_level(&log, "full"), "{log}");
    f.finish();
}

/// Prints whether a command got a stage base (`SAMBL_STAGE_BASE` or an
/// inherited `SAMBL_STAGE_BASE_OUTER`).
#[cfg(windows)]
const SHOW_NO_STAGE_BASE: &str = "(if defined SAMBL_STAGE_BASE (echo stage=yes) else (echo stage=no))& (if defined SAMBL_STAGE_BASE_OUTER (echo outer=yes) else (echo outer=no))";
#[cfg(not(windows))]
const SHOW_NO_STAGE_BASE: &str = "echo stage=${SAMBL_STAGE_BASE+yes}${SAMBL_STAGE_BASE-no}; echo outer=${SAMBL_STAGE_BASE_OUTER+yes}${SAMBL_STAGE_BASE_OUTER-no}";

/// Whether `log` has the output lines of `SHOW_NO_STAGE_BASE` with no
/// stage base at all.
fn shows_no_stage_base(log: &str) -> bool {
    let lines: Vec<&str> = log.lines().map(str::trim).collect();
    lines.contains(&"stage=no") && lines.contains(&"outer=no")
}

#[test]
fn an_attempt_with_no_start_commit_leaves_the_stage_base_unset_and_says_so() {
    // A nested daemon's checks: the outer check's stage base never reaches them.
    std::env::set_var("SAMBL_STAGE_BASE_OUTER", "outer-stage");
    let dir = Dir::new("check-stage-unset");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    // Started the old way: no checkout, so no start commits recorded.
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        Some(TestLevel::ChangeOnly),
        &[SHOW_NO_STAGE_BASE],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert!(
        log.contains(&format!(
            "# SAMBL_STAGE_BASE is not set: {attempt} has no start commit for the repo\n"
        )),
        "{log}"
    );
    assert!(shows_no_stage_base(&log), "{log}");
    std::env::remove_var("SAMBL_STAGE_BASE_OUTER");
}

/// A workspace setup command that prints the level it gets.
#[cfg(windows)]
const SETUP_LEVEL: &str = "echo setup-level=%SAMBL_CHECK_LEVEL%";
#[cfg(not(windows))]
const SETUP_LEVEL: &str = "echo setup-level=$SAMBL_CHECK_LEVEL";

#[test]
fn a_verify_plan_check_has_no_stage_base_and_its_local_setup_gets_the_full_level() {
    let mut f = VerifyFixture::new(
        "verify-stage-base",
        SHOW_NO_STAGE_BASE,
        TestingSettings::default(),
    );
    // The workspace setup command runs first in the Verify checkout.
    f.daemon
        .execute(Command::WorkspaceSetSetupCommand {
            workspace_id: workspace_key(&f.run.root, &f.run.id),
            repo: String::new(),
            command: SETUP_LEVEL.into(),
            timeout_secs: None,
        })
        .unwrap();
    let stage = f.run_verify();
    let check = checks(&f.daemon).pop().unwrap();
    let log = log_of(&check);
    assert_eq!(stage.status, StageStatus::Done, "{log}");
    assert_eq!(check.purpose, CheckPurpose::FinalVerification);
    assert!(
        check
            .commands
            .iter()
            .any(|step| step.kind == CheckStepKind::Setup && step.command == SETUP_LEVEL),
        "{:?}",
        check.commands
    );
    assert!(
        log.lines().any(|line| line.trim() == "setup-level=full"),
        "{log}"
    );
    assert!(!log.contains("# SAMBL_STAGE_BASE"), "{log}");
    assert!(shows_no_stage_base(&log), "{log}");
    f.finish();
}

/// Prints each repo's plan base and whether `SAMBL_BASE` is set, at the
/// workspace root of a multi-repo checkout.
#[cfg(windows)]
const SHOW_BASES: &str = "echo app=%SAMBL_BASE_ACME_BOOKING% az=%SAMBL_BASE_ACME_WEB%& if defined SAMBL_BASE (echo one=yes) else (echo one=no)";
#[cfg(not(windows))]
const SHOW_BASES: &str = "echo app=$SAMBL_BASE_ACME_BOOKING az=$SAMBL_BASE_ACME_WEB; if [ -n \"${SAMBL_BASE+x}\" ]; then echo one=yes; else echo one=no; fi";
#[cfg(windows)]
const DIFF_APP: &str = "cd acme-booking && git diff --name-only %SAMBL_BASE_ACME_BOOKING% HEAD";
#[cfg(not(windows))]
const DIFF_APP: &str = "cd acme-booking && git diff --name-only $SAMBL_BASE_ACME_BOOKING HEAD";

#[test]
fn checks_of_a_multi_repo_plan_get_each_repos_plan_base() {
    let root =
        crate::tests::multi_repo_workspace("check-bases", &["acme-booking", "acme-web"], &[]);
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = crate::tests::plan_on(&mut daemon, &root, "check-bases", WorktreePolicy::Isolated);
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
    commit(Path::new(&app.path), "feature.ts", "feature\n", "feature");
    let app_main = git(&root.join("acme-booking"), &["rev-parse", "main"]);
    let az_main = git(&root.join("acme-web"), &["rev-parse", "main"]);
    let run = daemon.run_by_id(&run_id).unwrap();

    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[SHOW_BASES, DIFF_APP],
        None,
    )
    .unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert!(
        log.contains(&format!("app={app_main} az={az_main}")),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            "# SAMBL_BASE_ACME_BOOKING={app_main} (merge-base of acme-booking's HEAD and main)"
        )),
        "{log}"
    );
    // Two repos, a command at the root: no single SAMBL_BASE.
    assert!(log.contains("one=no"), "{log}");
    let listed: Vec<&str> = log.lines().map(str::trim).collect();
    assert!(listed.contains(&"feature.ts"), "{log}");
    crate::tests::remove_multi_repo(&daemon, &root, &run_id);
}

/// About three seconds, then exits 0.
#[cfg(windows)]
const NAP: &str = "ping -n 4 127.0.0.1 >nul";
#[cfg(not(windows))]
const NAP: &str = "sleep 3";

/// A check's time limit counts awake time only (check-346584 lost its e2e
/// scripts when its 90 min limit fired the moment the PC woke from a
/// three-hour sleep): the PC "falls asleep" 200 ms into a check with a 1 s
/// limit, and its 3 s command plus the one after it still pass, though
/// the wall clock passed the limit long before.
#[test]
fn a_check_does_not_time_out_while_the_pc_sleeps() {
    let dir = Dir::new("awake-asleep");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let origin = Instant::now();
    daemon.checks.awake =
        crate::awake::AwakeClock::fake(move || (origin.elapsed().as_millis() as u64).min(200));

    let began = Instant::now();
    let check = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[NAP, "echo after-the-wake"],
        Some(1),
    )
    .unwrap();
    assert!(
        began.elapsed() > Duration::from_secs(1),
        "the wall clock passed the limit"
    );
    assert_eq!(check.status, CheckState::Pass, "{check:?}");
    assert_eq!(check.results.len(), 2);
    assert!(log_of(&check).contains("after-the-wake"));
    // Shown durations stay wall time: the command took its 3 s.
    assert!(check.results[0].duration_ms >= 1_500, "{check:?}");
}

/// Awake time past the limit times the check out as before (same state,
/// same detail): here each wall second is an awake minute, so the 1 min
/// limit passes within about a second of wall time.
#[test]
fn a_check_times_out_once_its_awake_time_passes_the_limit() {
    let dir = Dir::new("awake-limit");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let origin = Instant::now();
    daemon.checks.awake =
        crate::awake::AwakeClock::fake(move || origin.elapsed().as_millis() as u64 * 60);

    let began = Instant::now();
    let slow = start(&mut daemon, &run, &attempt, &agent, None, &[SLOW], Some(60)).unwrap();
    assert_eq!(slow.status, CheckState::Timeout, "{slow:?}");
    assert!(began.elapsed() < Duration::from_secs(20));
    assert_eq!(
        slow.results[0].detail.as_deref(),
        Some("timed out after 1 min")
    );
    assert!(checks::summary_line(&slow).contains("timed out after 1 min"));
}

// A local step's own limits (`step_watch`, as for remote steps):
// the no-output watchdog and the per-command limit, both in awake time.

/// A command for the shell that appends a line to `ticks` about every
/// second, forever, from a process in the background (its pipes inherited).
fn ticking(ticks: &Path) -> String {
    #[cfg(windows)]
    {
        format!(
            "start /b cmd /d /c \"for /l %i in (1,0,2) do @(echo x>>{}& ping -n 2 127.0.0.1 >nul)\"",
            ticks.display()
        )
    }
    #[cfg(not(windows))]
    {
        // `& true`: a bare trailing `&` before the next `;` is a sh syntax
        // error.
        format!(
            "(while :; do echo x >> '{}'; sleep 1; done) & true",
            ticks.display()
        )
    }
}

/// The background ticker of `ticking` is gone: the file stops growing.
fn ticks_stopped(ticks: &Path) -> bool {
    let size = || std::fs::metadata(ticks).map(|meta| meta.len()).unwrap_or(0);
    let before = size();
    std::thread::sleep(Duration::from_secs(3));
    size() == before
}

#[cfg(windows)]
const AND: &str = "&";
#[cfg(not(windows))]
const AND: &str = ";";

#[test]
fn a_local_commands_own_no_output_limit_beats_the_plan_and_the_workspace() {
    let dir = Dir::new("local-own-limit");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(
        &mut daemon,
        &dir.0,
        TestingSettings {
            no_output_minutes: Some(25),
            ..Default::default()
        },
    );
    daemon
        .execute(Command::WorkspaceSetTesting {
            workspace_id: workspace_key(&run.root, &run.id),
            testing: TestingSettings {
                no_output_minutes: Some(30),
                command_limit_minutes: Some(40),
                ..Default::default()
            },
        })
        .unwrap();
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    daemon.checks.awake = {
        let now = std::sync::Arc::clone(&now);
        crate::awake::AwakeClock::fake(move || now.load(std::sync::atomic::Ordering::SeqCst))
    };
    daemon.serving = true;
    let bare = format!("echo own-limit-hung{AND} {UNTIL_CANCELLED}");
    let silent = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[&format!("[sambl no-output=1] {bare}")],
        None,
    )
    .unwrap();
    assert_eq!(silent.commands[0].command, bare);
    settle_until(&mut daemon, "the command's output", |_| {
        // The line it printed, not the log header naming the command.
        log_of(&silent)
            .lines()
            .any(|line| line.trim() == "own-limit-hung")
    });
    now.fetch_add(61_000, std::sync::atomic::Ordering::SeqCst);
    settle_until(&mut daemon, "the command's own watchdog", |daemon| {
        check_of(daemon, &silent.id).status.finished()
    });
    let stopped = check_of(&daemon, &silent.id);
    let log = log_of(&stopped);
    assert_eq!(stopped.status, CheckState::Timeout, "{log}");
    assert_eq!(
        stopped.results[0].detail.as_deref(),
        Some(
            format!(
                "no output for 1 min in {}; last output: own-limit-hung",
                crate::step_watch::short(&bare)
            )
            .as_str()
        ),
        "{log}"
    );
    // The plan's no-output limit beats the workspace's; the command limit
    // comes from the workspace; the command's own beats both.
    assert!(
        log.contains("# step limits: no output 25 min (plan), command limit 40 min (workspace)"),
        "{log}"
    );
    assert!(
        log.contains("has its own: no output 1 min, command limit 40 min"),
        "{log}"
    );

    // A bad annotation is refused before anything runs.
    match start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &["[sambl no-output=soon] echo x"],
        None,
    ) {
        Err(DaemonError::Rejected(message)) => {
            assert!(message.contains("bad no-output 'soon'"), "{message}")
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_silent_local_command_is_stopped_after_its_no_output_limit_of_awake_time() {
    let dir = Dir::new("local-silent");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    daemon.checks.awake = {
        let now = std::sync::Arc::clone(&now);
        crate::awake::AwakeClock::fake(move || now.load(std::sync::atomic::Ordering::SeqCst))
    };
    daemon.checks.step_limits = Some(crate::step_watch::StepLimits {
        no_output: Some(Duration::from_secs(60)),
        command: None,
    });
    daemon.serving = true;
    // A few lines, then silence while a child of it lives on.
    let ticks = dir.0.join("silent-ticks");
    let command = format!(
        "{}{AND} echo first-line{AND} echo Executed 5542 of 10605 hung-spec{AND} {UNTIL_CANCELLED}",
        ticking(&ticks)
    );
    let silent = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[&command, "echo second-ran"],
        None,
    )
    .unwrap();
    settle_until(&mut daemon, "the command's output", |_| {
        log_of(&silent).contains("hung-spec") && ticks.exists()
    });
    // Wall time passes, awake time does not (the PC asleep): no stop.
    std::thread::sleep(Duration::from_secs(2));
    daemon.apply_check_results().unwrap();
    assert!(!check_of(&daemon, &silent.id).status.finished());

    now.fetch_add(61_000, std::sync::atomic::Ordering::SeqCst);
    settle_until(&mut daemon, "the watchdog", |daemon| {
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
                crate::step_watch::short(&command)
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
    assert!(
        checks::summary_line(&stopped).contains("no output for 1 min"),
        "{}",
        checks::summary_line(&stopped)
    );
    // Its whole tree is gone, the background child included.
    assert!(ticks_stopped(&ticks), "the child of the command still runs");
}

#[test]
fn a_child_holding_the_output_open_does_not_hold_up_a_finished_local_command() {
    let dir = Dir::new("local-holder");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    let ticks = dir.0.join("holder-ticks");
    let command = format!("{}{AND} echo parent-done", ticking(&ticks));
    let began = Instant::now();
    let check = start(&mut daemon, &run, &attempt, &agent, None, &[&command], None).unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert!(log.contains("parent-done"), "{log}");
    assert!(!log.contains("kept its output open"), "{log}");
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "{:?}",
        began.elapsed()
    );
    assert!(ticks_stopped(&ticks), "the child of the command still runs");
}

#[test]
fn a_printing_local_command_outlives_the_watchdog_but_not_its_own_limit() {
    let dir = Dir::new("local-chatty");
    let mut daemon = Daemon::in_memory().unwrap();
    let run = plan(&mut daemon, &dir.0, TestingSettings::default());
    let (attempt, agent) = worker_attempt(&mut daemon, &run);
    // Each wall second is ten awake seconds.
    let origin = Instant::now();
    daemon.checks.awake =
        crate::awake::AwakeClock::fake(move || origin.elapsed().as_millis() as u64 * 10);

    // A line about every second for six seconds (a minute of awake time),
    // longer than the 30 s no-output limit: it runs to its end.
    daemon.checks.step_limits = Some(crate::step_watch::StepLimits {
        no_output: Some(Duration::from_secs(30)),
        command: None,
    });
    #[cfg(windows)]
    let printing = "for /l %i in (1,1,6) do @(echo tick-%i& ping -n 2 127.0.0.1 >nul)";
    #[cfg(not(windows))]
    let printing = "for i in 1 2 3 4 5 6; do echo tick-$i; sleep 1; done";
    let check = start(&mut daemon, &run, &attempt, &agent, None, &[printing], None).unwrap();
    let log = log_of(&check);
    assert_eq!(check.status, CheckState::Pass, "{log}");
    assert!(log.lines().any(|line| line.trim() == "tick-6"), "{log}");
    assert!(check.results[0].duration_ms > 3_000, "{check:?}");

    // Its own limit stops it while the check's deadline is far away; a
    // failed command ends the check, so the next one does not run.
    daemon.checks.step_limits = Some(crate::step_watch::StepLimits {
        no_output: None,
        command: Some(Duration::from_secs(15)),
    });
    #[cfg(windows)]
    let endless = "for /l %i in (1,0,2) do @(echo tick-%i& ping -n 2 127.0.0.1 >nul)";
    #[cfg(not(windows))]
    let endless = "while :; do echo tick-1; sleep 1; done";
    let began = Instant::now();
    let limited = start(
        &mut daemon,
        &run,
        &attempt,
        &agent,
        None,
        &[endless, "echo second-ran"],
        None,
    )
    .unwrap();
    let log = log_of(&limited);
    assert_eq!(limited.status, CheckState::Timeout, "{log}");
    assert!(began.elapsed() < Duration::from_secs(20));
    assert_eq!(
        limited.results[0].detail.as_deref(),
        Some(
            format!(
                "{} ran past its 15 s limit; last output: tick-1",
                crate::step_watch::short(endless)
            )
            .as_str()
        ),
        "{log}"
    );
    assert_eq!(limited.results.len(), 1, "{log}");
    assert!(!log.contains("second-ran"), "{log}");
    assert!(
        log.contains("# last output before it was stopped:\n# | tick-1\n"),
        "{log}"
    );
}

/// `plan add --kind verify` through the RPC, as an agent (`by`) or the user.
fn add_verify_rpc(
    daemon: &mut Daemon,
    run: &Run,
    title: &str,
    by: Option<&str>,
) -> serde_json::Value {
    let response = daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: Command::PlanAddStage {
            run_id: run.id.clone(),
            stage_kind: StageKind::Verify,
            title: title.into(),
            spec: "verify".into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            by: by.map(|agent| AgentId(agent.into())),
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        },
        trace_id: None,
        request_id: None,
    });
    assert!(response.error.is_none(), "{:?}", response.error);
    response.result.unwrap()
}

/// An agent's hand-made Verify stage on a plan with Sambl's own Verify
/// plan stage is added with a hint that it will not count for Land; the
/// user's own add, and an agent's on a plan without one, get none.
#[test]
fn an_agents_hand_made_verify_stage_gets_a_will_not_count_hint() {
    let mut f = VerifyFixture::new("verify-hint", "echo suites-ok", TestingSettings::default());
    f.verify_stage();
    let run = f.run.clone();
    let agent = add_verify_rpc(&mut f.daemon, &run, "my verify", Some("agent-worker"));
    let hint = agent["hint"].as_str().expect("a hint");
    assert!(
        hint.starts_with(
            "This stage will not count for Land: only Sambl's own Verify plan stage does."
        ) && hint.contains("sambl check run --final --commands"),
        "{hint}"
    );
    assert!(agent["stage_id"].is_string());
    let user = add_verify_rpc(&mut f.daemon, &run, "user verify", None);
    assert!(user.get("hint").is_none(), "{user}");
    f.finish();

    // No test commands: no Verify plan stage exists or is due.
    let dir = Dir::new("verify-hint-none");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    let agent = add_verify_rpc(&mut daemon, &run, "my verify", Some("agent-worker"));
    assert!(agent.get("hint").is_none(), "{agent}");
    assert!(!pipeline(&daemon, &run.id)
        .iter()
        .any(Daemon::is_auto_verify));
}
