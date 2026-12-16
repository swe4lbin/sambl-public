//! Risky paths at merge time (`risky`), against a temp Git repo. A plan
//! runs one isolated worker; a live worker is a copy of the test fake agent
//! named `omp`
//! whose typed input is captured, an exited one has no process at all.
//! Never a real agent: plans are manual, and paused before anything could
//! dispatch a new worker.

use crate::*;
use sambl_natives::scratch::TempGuard;

struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Fixture {
    daemon: Daemon,
    run_id: RunId,
    workspace_id: String,
    stage_id: StageId,
    attempt_id: String,
    agent: AgentId,
    cwd: PathBuf,
    /// The live worker's real stdin, kept open so it does not exit.
    _stdin: Option<Box<dyn std::io::Write + Send>>,
    /// Last, so it is removed after everything above.
    dir: TempGuard,
}

impl Fixture {
    /// A plan with one running stage in an isolated worker checkout.
    /// `testing` is the plan's testing layer; `live` gives the attempt a
    /// running worker process.
    fn new(tag: &str, testing: TestingSettings, live: bool) -> Self {
        let dir = TempGuard::unique(&format!("risky-{tag}"));
        let repo = dir.join("repo");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(repo.join("packages/journal/src")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "risky@example.invalid"]);
        git(&repo, &["config", "user.name", "risky"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("readme.md"), "a\n").unwrap();
        std::fs::write(repo.join("packages/journal/src/lib.rs"), "// j\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);

        let mut daemon = Daemon::in_memory().unwrap();
        daemon.set_worktree_root(dir.join("worktrees"));
        daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "risky".into(),
                root: repo.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run = daemon.journal.runs().unwrap().remove(0);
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
        let stage_id = StageId("stage-risky".into());
        daemon
            .journal
            .append(&Event::StageAdded {
                run_id: run.id.clone(),
                stage: Stage {
                    auto_accepted: false,
                    id: stage_id.clone(),
                    kind: StageKind::Implementor,
                    title: "touch the journal".into(),
                    spec: String::new(),
                    status: StageStatus::Running,
                    progress: 0.0,
                    done_items: 0,
                    total_items: 1,
                    owner: None,
                    gate: false,
                    proposed_by: ProposedBy::Human,
                    accepted: true,
                    parallel_group: None,
                    repos: Vec::new(),
                    test_level: None,
                    test_level_reason: String::new(),
                    test_level_set_by: None,
                    risk_accepted: None,
                    auto_added: false,
                    runs_on: None,
                    cloud_primary: None,
                    local_reason: None,
                },
                after: None,
            })
            .unwrap();
        let attempt_id = "attempt-risky".to_string();
        let fixed = daemon.attempt_test_level(&run.id, &stage_id);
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
                    run_id: run.id.clone(),
                    stage_id: stage_id.clone(),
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
        let cwd = PathBuf::from(
            daemon
                .prepare_worker_checkout(&run.id, &attempt_id)
                .unwrap(),
        );
        let (agent, stdin) = if live {
            let omp = sambl_test_fakes::copy_fake_agent("omp", &dir.join("bin"));
            let binary = omp.to_string_lossy().into_owned();
            daemon
                .spawn_session(
                    run.id.clone(),
                    PaneId(format!("pane-{attempt_id}")),
                    "worker · touch the journal".into(),
                    AgentProfile {
                        skip_permissions: None,
                        permission_mode: None,
                        name: "worker".into(),
                        binary: binary.clone(),
                        args: Vec::new(),
                        profile: String::new(),
                        native_session: None,
                        allowed_tools: Vec::new(),
                        claude_account: None,
                        claude_fork_from: None,
                    },
                    binary,
                    Vec::new(),
                    cwd.to_string_lossy().into_owned(),
                    100,
                    30,
                    false,
                    Some(attempt_id.clone()),
                )
                .unwrap();
            let agent = daemon
                .journal
                .attempt(&attempt_id)
                .unwrap()
                .unwrap()
                .agent_id
                .unwrap();
            let stdin = std::mem::replace(
                &mut *daemon.ptys[&agent.0].write.lock().unwrap(),
                Box::new(Capture(Arc::new(Mutex::new(Vec::new())))),
            );
            (agent, Some(stdin))
        } else {
            // Started the way dispatch records it, but no process runs.
            let agent = AgentId("agent-gone".into());
            daemon
                .journal
                .append(&Event::AttemptStarted {
                    attempt_id: attempt_id.clone(),
                    agent_id: Some(agent.clone()),
                    started_at: "1".into(),
                    test_level: fixed,
                })
                .unwrap();
            (agent, None)
        };
        let workspace_id = workspace_key(&run.root, &run.id);
        Self {
            dir,
            daemon,
            run_id: run.id,
            workspace_id,
            stage_id,
            attempt_id,
            agent,
            cwd,
            _stdin: stdin,
        }
    }

    fn risky(&mut self, glob: &str, min_level: TestLevel, reason: &str) {
        self.daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: self.workspace_id.clone(),
                entry_id: None,
                section: KnowledgeSection::RiskyPaths,
                title: String::new(),
                body: reason.into(),
                paths: Vec::new(),
                repos: Vec::new(),
                risky: Some(RiskyPath {
                    glob: glob.into(),
                    min_level,
                }),
                retire: false,
                by: None,
                test_commands: None,
                anchors: Default::default(),
                scope: None,
            })
            .unwrap();
    }

    fn commit(&self, file: &str) {
        std::fs::write(self.cwd.join(file), "changed\n").unwrap();
        git(&self.cwd, &["add", "."]);
        git(&self.cwd, &["commit", "-q", "-m", "work"]);
    }

    fn done(&mut self) -> Result<Vec<u64>, DaemonError> {
        self.daemon.execute(Command::WorkerDone {
            run_id: self.run_id.clone(),
            attempt_id: self.attempt_id.clone(),
            agent_id: self.agent.clone(),
            outcome: AttemptStatus::Succeeded,
            summary: "done".into(),
            handover: None,
        })
    }

    fn attempt(&self) -> StageAttempt {
        self.daemon
            .journal
            .attempt(&self.attempt_id)
            .unwrap()
            .unwrap()
    }

    fn stage(&self) -> Stage {
        self.daemon
            .stage_for_run(&self.run_id, &self.stage_id)
            .unwrap()
    }

    fn item(&self) -> Option<AttentionItem> {
        let id = risky_attention_id(&self.attempt_id);
        self.daemon
            .journal
            .attention()
            .unwrap()
            .into_iter()
            .find(|item| item.id == id)
    }

    fn worker_messages(&self) -> Vec<OrchestrationMessage> {
        self.daemon
            .journal
            .messages()
            .unwrap()
            .into_iter()
            .filter(|message| message.message_type == "risky_paths" && message.to == self.agent.0)
            .collect()
    }

    /// Files on the plan branch.
    fn plan_files(&self) -> String {
        let run = self.daemon.run_by_id(&self.run_id).unwrap();
        let plan = &run.branches[0];
        git(
            Path::new(&plan.worktree),
            &["ls-tree", "-r", "--name-only", &plan.plan_branch],
        )
    }

    fn plan_log(&self) -> String {
        let run = self.daemon.run_by_id(&self.run_id).unwrap();
        let plan = &run.branches[0];
        git(
            Path::new(&plan.worktree),
            &["log", "--format=%s", &plan.plan_branch],
        )
    }

    fn pause(&mut self) {
        self.daemon
            .execute(Command::RunSetPaused {
                run_id: self.run_id.clone(),
                paused: true,
                stop_workers: false,
                by: None,
            })
            .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for pty in self.daemon.ptys.values() {
            if let Ok(mut child) = pty.child.lock() {
                let _ = child.kill();
            }
        }
        let run = self.daemon.run_by_id(&self.run_id);
        if let Some(plan) = run.as_ref().and_then(|run| run.branches.first()) {
            let repo = self.dir.join("repo");
            let _ = worktrees::remove(&repo, &self.cwd, true);
            let _ = worktrees::remove(&repo, Path::new(&plan.worktree), true);
        }
    }
}

fn rejection(result: Result<Vec<u64>, DaemonError>) -> String {
    match result {
        Err(DaemonError::Rejected(message)) => message,
        other => panic!("expected a held merge, got {other:?}"),
    }
}

#[test]
fn a_risky_diff_holds_the_merge_raises_the_level_and_merges_on_the_next_done() {
    let mut f = Fixture::new("raise", TestingSettings::default(), true);
    f.risky(
        "packages/journal",
        TestLevel::Full,
        "journal migrations: replay every old journal",
    );
    f.risky("docs/**", TestLevel::Affected, "never matches here");
    assert_eq!(f.attempt().test_level.unwrap().level, TestLevel::ChangeOnly);
    f.commit("packages/journal/src/lib.rs");

    let message = rejection(f.done());
    assert!(message.contains("Nothing was merged"), "{message}");
    assert!(message.contains("packages/journal/src/lib.rs matches `packages/journal` (min full"));
    assert!(message.contains("journal migrations: replay every old journal"));
    assert!(message.contains("Your level is now full. Test as the regenerated section below says"));
    // The regenerated testing section: the new level, why, and what to run.
    assert!(message.contains("TESTING FOR THIS STAGE"), "{message}");
    assert!(message.contains("Level: full (raised for risky paths)."));
    assert!(message.contains("Raised to full because your changes touch risky paths"));
    assert!(message.contains("- all test suites plus the e2e checks relevant to the stage"));
    assert!(message.contains("Time budget: 60 minutes of testing at full"));
    assert!(message.contains("call `sambl worker done` again"));
    let attempt = f.attempt();
    assert_eq!(attempt.status, AttemptStatus::Running);
    let raised = attempt.test_level.unwrap();
    assert_eq!(raised.level, TestLevel::Full);
    assert_eq!(raised.source, TestingSource::RiskyPaths);
    assert_eq!(raised.risky.len(), 1);
    assert_eq!(raised.risky[0].path, "packages/journal/src/lib.rs");
    assert_eq!(
        raised.risky[0].reason,
        "journal migrations: replay every old journal"
    );
    assert_eq!(f.stage().status, StageStatus::Running);
    assert!(
        !f.plan_log().contains("work"),
        "nothing merged into the plan branch"
    );
    let told = f.worker_messages();
    assert_eq!(told.len(), 1);
    assert!(told[0].body.contains("Your level is now full"));
    assert!(told[0]
        .body
        .contains("Level: full (raised for risky paths)."));
    assert!(
        f.item().is_none(),
        "a live worker gets a message, not an item"
    );
    assert!(f
        .daemon
        .journal
        .messages()
        .unwrap()
        .iter()
        .any(|message| message.to == "orchestrator" && message.message_type == "risky_paths"));

    // At the raised level the same diff merges.
    f.done().unwrap();
    assert_eq!(f.attempt().status, AttemptStatus::Succeeded);
    assert_eq!(f.stage().status, StageStatus::Done);
    assert!(f.plan_log().contains("work"));
}

#[test]
fn a_diff_outside_the_risky_paths_merges() {
    let mut f = Fixture::new("clear", TestingSettings::default(), true);
    f.risky("packages/journal/**", TestLevel::Full, "journal");
    // At the attempt's level or below, a risky path holds nothing.
    f.risky("readme.md", TestLevel::ChangeOnly, "docs");
    f.commit("readme.md");
    f.commit("notes.txt");
    f.done().unwrap();
    assert_eq!(f.stage().status, StageStatus::Done);
    assert!(f.plan_files().contains("notes.txt"));
    assert!(f.worker_messages().is_empty());
    assert_eq!(
        f.attempt().test_level.unwrap().source,
        TestingSource::BuiltIn
    );
}

#[test]
fn an_exited_worker_leaves_a_rerun_item_and_the_rerun_is_at_the_level() {
    let mut f = Fixture::new("exited", TestingSettings::default(), false);
    f.risky("packages/journal", TestLevel::Affected, "journal replay");
    f.commit("packages/journal/src/lib.rs");

    let message = rejection(f.done());
    assert!(message.contains("need testing level affected"), "{message}");
    let item = f.item().expect("a rerun item");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_RISKY_RERUN));
    assert_eq!(item.test_level, Some(TestLevel::Affected));
    assert_eq!(item.stage_id.as_ref(), Some(&f.stage_id));
    assert!(
        item.label.contains("Rerun at level affected"),
        "{}",
        item.label
    );
    assert_eq!(item.risky[0].path, "packages/journal/src/lib.rs");
    let attempt = f.attempt();
    assert_eq!(attempt.status, AttemptStatus::Cancelled);
    assert!(
        attempt.worktree.is_some(),
        "the checkout is kept for the rerun"
    );
    assert_eq!(f.stage().status, StageStatus::Blocked);
    assert!(!f.plan_log().contains("work"));

    // Only the user answers.
    let refused = f.daemon.execute(Command::AttemptRiskyResolve {
        attempt_id: f.attempt_id.clone(),
        accept_risk: false,
        by: Some(AgentId("agent-orch".into())),
    });
    assert!(rejection(refused).contains("only the user"));

    // Paused, so the rerun is queued without launching anything.
    f.pause();
    f.daemon
        .execute(Command::AttemptRiskyResolve {
            attempt_id: f.attempt_id.clone(),
            accept_risk: false,
            by: None,
        })
        .unwrap();
    assert!(f.item().is_none());
    let stage = f.stage();
    assert_eq!(stage.status, StageStatus::Queued);
    assert_eq!(stage.test_level, Some(TestLevel::Affected));
    assert_eq!(stage.test_level_set_by, Some(TestLevelSetter::User));
    assert_eq!(stage.test_level_reason, "risky paths: packages/journal");
    assert_eq!(
        f.daemon
            .attempt_test_level(&f.run_id, &f.stage_id)
            .unwrap()
            .level,
        TestLevel::Affected
    );
}

#[test]
fn a_raised_worker_that_exits_leaves_a_rerun_item() {
    let mut f = Fixture::new("raised-exit", TestingSettings::default(), true);
    f.risky("packages/journal", TestLevel::Full, "journal");
    f.commit("packages/journal/src/lib.rs");
    rejection(f.done());
    let pty = f.daemon.ptys[&f.agent.0].clone();
    pty.child.lock().unwrap().kill().unwrap();
    let mut item = None;
    for _ in 0..100 {
        f.daemon.poll_exits().unwrap();
        item = f.item();
        if item.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let item = item.expect("a rerun item after the worker exited");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_RISKY_RERUN));
    assert_eq!(item.test_level, Some(TestLevel::Full));
    assert_eq!(f.attempt().status, AttemptStatus::Cancelled);
    assert_eq!(
        f.stage().status,
        StageStatus::Blocked,
        "never retried at the old level"
    );
}

#[test]
fn a_hotfix_plan_asks_the_user_instead_of_raising_past_its_max() {
    let hotfix = TestingSettings {
        test_level: Some(TestLevel::Hotfix),
        max_test_level: Some(TestLevel::Hotfix),
        ..TestingSettings::default()
    };
    let mut f = Fixture::new("ceiling", hotfix, true);
    f.risky("packages/journal", TestLevel::Full, "journal");
    f.commit("packages/journal/src/lib.rs");

    let message = rejection(f.done());
    assert!(
        message.contains("above this plan's max level hotfix"),
        "{message}"
    );
    assert!(message.contains("wait for their answer"));
    let attempt = f.attempt();
    assert_eq!(
        attempt.test_level.as_ref().unwrap().level,
        TestLevel::Hotfix,
        "not raised"
    );
    assert_eq!(attempt.status, AttemptStatus::Running);
    let item = f.item().expect("a ceiling item");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_RISKY_CEILING));
    assert_eq!(item.test_level, Some(TestLevel::Full));
    assert!(item
        .label
        .contains("Allow level full for this step, or accept the risk"));
    // Finishing again changes nothing until the user answers.
    rejection(f.done());
    assert!(!f.plan_log().contains("work"));

    f.daemon
        .execute(Command::AttemptRiskyResolve {
            attempt_id: f.attempt_id.clone(),
            accept_risk: true,
            by: None,
        })
        .unwrap();
    assert!(f.item().is_none());
    assert_eq!(f.stage().risk_accepted, Some(TestLevel::Full));
    assert_eq!(f.attempt().test_level.unwrap().level, TestLevel::Hotfix);
    assert!(f
        .worker_messages()
        .iter()
        .any(|message| message.body.contains("The user accepted the risk")));
    f.done().unwrap();
    assert_eq!(f.stage().status, StageStatus::Done);
    assert!(f.plan_log().contains("work"));
}

#[test]
fn allowing_the_higher_level_on_a_hotfix_plan_raises_the_live_attempt() {
    let hotfix = TestingSettings {
        test_level: Some(TestLevel::Hotfix),
        max_test_level: Some(TestLevel::Hotfix),
        ..TestingSettings::default()
    };
    let mut f = Fixture::new("allow", hotfix, true);
    f.risky("packages/journal", TestLevel::Affected, "journal");
    f.commit("packages/journal/src/lib.rs");
    rejection(f.done());
    f.daemon
        .execute(Command::AttemptRiskyResolve {
            attempt_id: f.attempt_id.clone(),
            accept_risk: false,
            by: None,
        })
        .unwrap();
    let stage = f.stage();
    assert_eq!(stage.test_level, Some(TestLevel::Affected));
    assert_eq!(stage.test_level_set_by, Some(TestLevelSetter::User));
    let fixed = f.attempt().test_level.unwrap();
    assert_eq!(
        (fixed.level, fixed.source),
        (TestLevel::Affected, TestingSource::RiskyPaths)
    );
    let allowed = f
        .worker_messages()
        .into_iter()
        .find(|message| message.body.contains("The user allowed level affected"))
        .expect("the worker is told");
    // With the regenerated testing section at the allowed level.
    assert!(allowed
        .body
        .contains("Level: affected (raised for risky paths)."));
    assert!(allowed
        .body
        .contains("Time budget: 30 minutes of testing at affected"));
    f.done().unwrap();
    assert_eq!(f.stage().status, StageStatus::Done);
}

#[test]
fn a_miss_becomes_a_risky_path_proposal_the_user_accepts() {
    let mut f = Fixture::new("miss", TestingSettings::default(), false);
    let refused = f.daemon.execute(Command::KnowledgeProposeRiskyMiss {
        run_id: f.run_id.clone(),
        stage_id: f.stage_id.clone(),
        level: Some(TestLevel::Full),
        check: "cargo test -p sambl-journal".into(),
        files: vec!["packages/journal/src/lib.rs".into()],
        repo: None,
        glob: None,
        min_level: None,
        agent_id: None,
    });
    assert!(rejection(refused).contains("already ran at full"));
    // The level defaults to the one the stage's attempt ran at.
    f.daemon
        .execute(Command::KnowledgeProposeRiskyMiss {
            run_id: f.run_id.clone(),
            stage_id: f.stage_id.clone(),
            level: None,
            check: "cargo test -p sambl-journal".into(),
            files: vec![
                "packages/journal/src/lib.rs".into(),
                "packages/journal/src/replay.rs".into(),
            ],
            repo: None,
            glob: None,
            min_level: None,
            agent_id: Some(AgentId("agent-verify".into())),
        })
        .unwrap();
    let snapshot = f.daemon.snapshot().unwrap();
    let proposal = snapshot
        .knowledge_proposals
        .iter()
        .find(|proposal| proposal.workspace_id == f.workspace_id)
        .expect("a pending proposal")
        .clone();
    assert_eq!(proposal.section, KnowledgeSection::RiskyPaths);
    assert_eq!(
        proposal.risky,
        Some(RiskyPath {
            glob: "packages/journal/src/**".into(),
            min_level: TestLevel::Affected,
        })
    );
    assert_eq!(proposal.title, "packages/journal/src/**");
    assert!(
        proposal.body.contains("ran at change-only"),
        "{}",
        proposal.body
    );
    assert!(proposal.body.contains("cargo test -p sambl-journal failed"));
    assert_eq!(proposal.status, ProposalStatus::Pending);
    f.daemon
        .execute(Command::KnowledgeResolve {
            proposal_id: proposal.id.clone(),
            accept: true,
            by: None,
            edit: None,
            note: None,
        })
        .unwrap();
    let entry = f
        .daemon
        .journal
        .knowledge()
        .unwrap()
        .into_iter()
        .find(|entry| entry.risky.is_some())
        .expect("an active risky path");
    assert_eq!(entry.status, KnowledgeStatus::Active);
    assert_eq!(entry.risky.unwrap().min_level, TestLevel::Affected);
}

#[test]
fn risky_entries_are_validated_rendered_and_edited() {
    let mut f = Fixture::new("entries", TestingSettings::default(), false);
    let write = |risky: Option<RiskyPath>, section: KnowledgeSection, workspace_id: &str| {
        Command::KnowledgeWrite {
            workspace_id: workspace_id.into(),
            entry_id: None,
            section,
            title: String::new(),
            body: "why".into(),
            paths: Vec::new(),
            repos: Vec::new(),
            risky,
            retire: false,
            by: None,
            test_commands: None,
            anchors: Default::default(),
            scope: None,
        }
    };
    let ws = f.workspace_id.clone();
    let path = |glob: &str, min_level| {
        Some(RiskyPath {
            glob: glob.into(),
            min_level,
        })
    };
    for (cmd, expected) in [
        (
            write(None, KnowledgeSection::RiskyPaths, &ws),
            "needs a glob",
        ),
        (
            write(path("a", TestLevel::Full), KnowledgeSection::Test, &ws),
            "only risky-paths entries",
        ),
        (
            write(
                path("a", TestLevel::Hotfix),
                KnowledgeSection::RiskyPaths,
                &ws,
            ),
            "hotfix is the lowest level",
        ),
        (
            write(
                path("../a", TestLevel::Full),
                KnowledgeSection::RiskyPaths,
                &ws,
            ),
            "relative to the repo root",
        ),
    ] {
        assert!(
            rejection(f.daemon.execute(cmd)).contains(expected),
            "{expected}"
        );
    }
    f.daemon
        .execute(write(
            path(".\\packages\\natives\\src\\conpty.rs", TestLevel::Full),
            KnowledgeSection::RiskyPaths,
            &ws,
        ))
        .unwrap();
    let entry = f.daemon.journal.knowledge().unwrap().remove(0);
    assert_eq!(entry.title, "packages/natives/src/conpty.rs");
    assert_eq!(
        entry.risky.as_ref().unwrap().glob,
        "packages/natives/src/conpty.rs"
    );
    let run = f.daemon.run_by_id(&f.run_id).unwrap();
    let snapshot = f.daemon.snapshot().unwrap();
    let block = f
        .daemon
        .knowledge_block(&snapshot, &run, crate::knowledge::Audience::Worker, None);
    assert!(
        block.contains("## risky-paths\n- [") && block.contains("] `packages/natives/src/conpty.rs` needs level full or higher (enforced when the stage merges): why"),
        "{block}"
    );
    // Edit its level, then retire it.
    f.daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: ws.clone(),
            entry_id: Some(entry.id.clone()),
            section: KnowledgeSection::RiskyPaths,
            title: entry.title.clone(),
            body: "why".into(),
            paths: Vec::new(),
            repos: Vec::new(),
            risky: path("packages/natives/src/conpty.rs", TestLevel::Affected),
            retire: false,
            by: None,
            test_commands: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    let edited = f.daemon.journal.knowledge().unwrap().remove(0);
    assert_eq!(edited.risky.unwrap().min_level, TestLevel::Affected);
    assert_eq!(edited.version, 2);
}

/// Serving, `http::rpc` takes the diff before the lock and hands it to that
/// worker done; a diff of another attempt is ignored.
#[test]
fn worker_done_uses_the_diff_taken_outside_the_lock() {
    let mut f = Fixture::new("outside", TestingSettings::default(), true);
    f.risky("packages/journal", TestLevel::Full, "journal");
    f.commit("packages/journal/src/lib.rs");
    let job = f
        .daemon
        .risky_diff_job(&f.attempt_id)
        .expect("a diff to take");
    let (attempt, diff) = job.run();
    assert_eq!(attempt, f.attempt_id);
    assert_eq!(
        diff.unwrap()
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        ["packages/journal/src/lib.rs"]
    );
    // Another attempt's diff: this attempt is diffed again, and held.
    f.daemon
        .set_risky_diff(Some(("attempt-other".into(), Ok(Default::default()))));
    rejection(f.done());
    assert_eq!(f.attempt().test_level.unwrap().level, TestLevel::Full);

    // Its own diff is what counts: an empty one merges at its level.
    let mut g = Fixture::new("outside-own", TestingSettings::default(), true);
    g.risky("packages/journal", TestLevel::Full, "journal");
    g.commit("packages/journal/src/lib.rs");
    g.daemon
        .set_risky_diff(Some((g.attempt_id.clone(), Ok(Default::default()))));
    g.done().unwrap();
    assert_eq!(g.stage().status, StageStatus::Done);
    assert_eq!(g.attempt().test_level.unwrap().level, TestLevel::ChangeOnly);
}

impl Fixture {
    fn plan(&self) -> PlanRepoBranch {
        self.daemon.run_by_id(&self.run_id).unwrap().branches[0].clone()
    }

    /// Commit `file` on the plan branch, in the plan worktree: another
    /// worker's merge.
    fn plan_commit(&self, file: &str) {
        let plan = PathBuf::from(self.plan().worktree);
        std::fs::create_dir_all(plan.join(file).parent().unwrap()).unwrap();
        std::fs::write(plan.join(file), "plan\n").unwrap();
        git(&plan, &["add", "."]);
        git(&plan, &["commit", "-q", "-m", "other worker"]);
    }

    /// Commit `file` on the user's main branch.
    fn main_commit(&self, file: &str) {
        let repo = self.dir.join("repo");
        std::fs::write(repo.join(file), "main\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "main moved"]);
    }

    /// `git merge` `rev` into the worker's branch.
    fn worker_merge(&self, rev: &str) {
        git(&self.cwd, &["merge", "-q", "--no-edit", rev]);
    }
}

/// The bug of attempt-77547: the plan branch merged main (and another
/// worker's risky change), the worker merged the plan branch as told and
/// changed only safe files. None of the plan branch's files are its own.
#[test]
fn files_merged_in_from_the_plan_branch_are_not_the_workers() {
    let mut f = Fixture::new("plan-merge", TestingSettings::default(), true);
    f.risky("packages/journal", TestLevel::Full, "journal");
    f.commit("notes.txt");
    f.main_commit("packages/journal/src/lib.rs");
    let plan = f.plan();
    git(
        Path::new(&plan.worktree),
        &["merge", "-q", "--no-edit", "main"],
    );
    f.plan_commit("packages/journal/src/other.rs");
    f.worker_merge(&plan.plan_branch);
    f.commit("more-notes.txt");

    let job = f.daemon.risky_diff_job(&f.attempt_id).unwrap();
    let diff = job.run().1.unwrap();
    let mut files: Vec<&str> = diff.files.iter().map(|file| file.path.as_str()).collect();
    files.sort();
    assert_eq!(files, ["more-notes.txt", "notes.txt"]);
    assert!(diff.merged.is_empty(), "{:?}", diff.merged);

    f.done().unwrap();
    assert_eq!(f.stage().status, StageStatus::Done);
    assert!(f.worker_messages().is_empty());
    assert_eq!(f.attempt().test_level.unwrap().level, TestLevel::ChangeOnly);
}

/// A risky file the worker changed itself still holds the merge, and only
/// its own files are listed, not those the plan branch brought in.
#[test]
fn a_risky_file_the_worker_changed_after_merging_the_plan_branch_holds() {
    let mut f = Fixture::new("plan-merge-own", TestingSettings::default(), true);
    f.risky("packages/journal", TestLevel::Full, "journal");
    f.plan_commit("packages/journal/src/other.rs");
    f.commit("packages/journal/src/lib.rs");
    f.worker_merge(&f.plan().plan_branch);

    let message = rejection(f.done());
    assert!(
        message.contains("packages/journal/src/lib.rs matches"),
        "{message}"
    );
    assert!(!message.contains("other.rs"), "{message}");
    assert!(
        !message.contains("includes files from a merge"),
        "{message}"
    );
    let raised = f.attempt().test_level.unwrap();
    assert_eq!(raised.level, TestLevel::Full);
    assert_eq!(raised.risky.len(), 1);
}

/// Without its plan branch the diff falls back to where the checkout
/// started, so what the worker merged counts, and the hold says so.
#[test]
fn a_missing_plan_branch_falls_back_to_the_fork_point() {
    let mut f = Fixture::new("plan-gone", TestingSettings::default(), true);
    f.risky("packages/journal", TestLevel::Full, "journal");
    f.commit("notes.txt");
    f.plan_commit("packages/journal/src/other.rs");
    let plan = f.plan();
    f.worker_merge(&plan.plan_branch);
    git(
        &f.cwd,
        &[
            "update-ref",
            "-d",
            &format!("refs/heads/{}", plan.plan_branch),
        ],
    );

    let message = rejection(f.done());
    assert!(
        message.contains("packages/journal/src/other.rs matches"),
        "{message}"
    );
    assert!(
        message.contains(&format!(
            "This diff includes files from a merge of {}",
            plan.plan_branch
        )),
        "{message}"
    );
}

/// A worker that merged main itself, not through the plan branch: main's
/// files count as its changes, and the hold names the merge.
#[test]
fn a_direct_merge_of_main_counts_and_is_named() {
    let mut f = Fixture::new("main-merge", TestingSettings::default(), false);
    f.risky("packages/journal", TestLevel::Affected, "journal");
    f.commit("notes.txt");
    f.main_commit("packages/journal/src/lib.rs");
    f.worker_merge("main");

    let message = rejection(f.done());
    assert!(
        message.contains("packages/journal/src/lib.rs matches"),
        "{message}"
    );
    assert!(
        message.contains("This diff includes files from a merge of main:"),
        "{message}"
    );
    let item = f.item().expect("a rerun item");
    assert!(
        item.label
            .contains("(packages/journal/src/lib.rs; includes files from a merge of main)"),
        "{}",
        item.label
    );
}
