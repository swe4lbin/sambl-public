//! Forking a plan (`RunFork`, `fork`) against a temp Git repo: what the fork
//! copies, its plan branch at the source tip, landing both, refusals, the
//! lineage after a replay, the orchestrator context and the knowledge that
//! follows the copied commits. Plans are manual and no agent process ever
//! starts: workers exist only in the journal.

use crate::knowledge::Audience;
use crate::*;
use sambl_natives::scratch::TempGuard;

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
    repo: PathBuf,
    daemon: Daemon,
    /// Last, so it is removed after the daemon is gone.
    _dir: TempGuard,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = TempGuard::unique(&format!("fork-{tag}"));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "fork@example.invalid"]);
        git(&repo, &["config", "user.name", "fork"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("readme.md"), "a\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let mut daemon = Daemon::in_memory().unwrap();
        daemon.set_worktree_root(dir.join("worktrees"));
        Self {
            repo,
            daemon,
            _dir: dir,
        }
    }

    fn settings() -> PlanSettings {
        PlanSettings {
            worktree_policy: WorktreePolicy::Isolated,
            start_policy: StartPolicy::Manual,
            testing: TestingSettings {
                final_verification: FinalVerification {
                    mode: Some(FinalVerificationMode::None),
                    when: None,
                    scope: None,
                },
                ..TestingSettings::default()
            },
            ..PlanSettings::default()
        }
    }

    /// A manual isolated plan (`parent` makes it a subplan).
    fn plan(&mut self, name: &str, parent: Option<&RunId>) -> RunId {
        self.daemon
            .execute(Command::RunCreate {
                by: None,
                parent: parent.cloned(),
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: name.into(),
                root: self.repo.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run_id = self.daemon.journal.runs().unwrap().pop().unwrap().id;
        self.daemon
            .execute(Command::RunSetSettings {
                run_id: run_id.clone(),
                settings: Self::settings(),
            })
            .unwrap();
        run_id
    }

    fn stage(&mut self, run_id: &RunId, id: &str, status: StageStatus, accepted: bool) {
        self.daemon
            .journal
            .append(&Event::StageAdded {
                run_id: run_id.clone(),
                stage: Stage {
                    auto_accepted: false,
                    id: StageId(id.into()),
                    kind: StageKind::Implementor,
                    title: format!("{id} work"),
                    spec: format!("{id} spec"),
                    status,
                    progress: if status == StageStatus::Done {
                        1.0
                    } else {
                        0.5
                    },
                    done_items: 1,
                    total_items: 2,
                    owner: None,
                    gate: id.contains("gate"),
                    proposed_by: if accepted {
                        ProposedBy::Human
                    } else {
                        ProposedBy::Agent
                    },
                    accepted,
                    parallel_group: id.contains("group").then(|| "g".to_string()),
                    repos: Vec::new(),
                    test_level: Some(TestLevel::Affected),
                    test_level_reason: format!("{id} reason"),
                    test_level_set_by: None,
                    risk_accepted: Some(TestLevel::Full),
                    auto_added: false,
                    runs_on: None,
                    cloud_primary: None,
                    local_reason: None,
                },
                after: None,
            })
            .unwrap();
    }

    /// A running worker on `stage` in its own checkout (creating the plan
    /// branch on first use). Returns its checkout.
    fn start_worker(&mut self, run_id: &RunId, stage: &str) -> PathBuf {
        let attempt_id = format!("attempt-{stage}");
        self.daemon
            .journal
            .append(&Event::AttemptCreated {
                attempt: StageAttempt {
                    id: attempt_id.clone(),
                    run_id: run_id.clone(),
                    stage_id: StageId(stage.into()),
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
                    briefed_knowledge: Vec::new(),
                    start_commits: Vec::new(),
                    cloud: None,
                    handover: None,
                    brief_sections: None,
                },
            })
            .unwrap();
        let cwd = PathBuf::from(
            self.daemon
                .prepare_worker_checkout(run_id, &attempt_id)
                .unwrap(),
        );
        self.daemon
            .journal
            .append(&Event::AttemptStarted {
                attempt_id,
                agent_id: Some(AgentId(format!("agent-{stage}"))),
                started_at: "1".into(),
                test_level: None,
            })
            .unwrap();
        cwd
    }

    fn run(&self, run_id: &RunId) -> Run {
        self.daemon.run_by_id(run_id).unwrap()
    }

    /// The plan's stages in pipeline order.
    fn stages(&self, run_id: &RunId) -> Vec<Stage> {
        let run = self.run(run_id);
        let stages = self.daemon.journal.stages_of_run(run_id).unwrap();
        run.pipeline
            .stages
            .iter()
            .map(|id| stages.iter().find(|stage| stage.id == *id).unwrap().clone())
            .collect()
    }

    fn plan_worktree(&self, run_id: &RunId) -> PathBuf {
        PathBuf::from(&self.run(run_id).branches[0].worktree)
    }

    fn tip(&self, run_id: &RunId) -> String {
        let branch = self.run(run_id).branches[0].plan_branch.clone();
        git(&self.repo, &["rev-parse", &format!("refs/heads/{branch}")])
    }

    /// Commit `file` in `dir`; returns the new HEAD.
    fn commit(dir: &Path, file: &str, text: &str) -> String {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", &format!("change {file}")]);
        git(dir, &["rev-parse", "HEAD"])
    }

    fn fork(
        &mut self,
        run_id: &RunId,
        title: Option<&str>,
        include_unfinished: bool,
    ) -> Result<RunId, DaemonError> {
        let before: Vec<RunId> = self
            .daemon
            .journal
            .runs()
            .unwrap()
            .into_iter()
            .map(|run| run.id)
            .collect();
        self.daemon.execute(Command::RunFork {
            run_id: run_id.clone(),
            title: title.map(str::to_string),
            include_unfinished,
            by: None,
        })?;
        Ok(self
            .daemon
            .journal
            .runs()
            .unwrap()
            .into_iter()
            .find(|run| !before.contains(&run.id))
            .expect("the fork")
            .id)
    }

    fn land(&mut self, run_id: &RunId) {
        let preview = self.daemon.land_preview(run_id, None).unwrap();
        let expect = preview
            .repos
            .iter()
            .map(|repo| LandExpectation {
                repo: repo.repo.clone(),
                base_sha: repo.base_sha.clone(),
                plan_sha: repo.plan_sha.clone(),
            })
            .collect();
        self.daemon
            .execute(Command::RunLand {
                run_id: run_id.clone(),
                repos: None,
                expect,
                skip_verify: None,
                allow_failed: None,
                by: None,
            })
            .unwrap();
    }

    fn rejection(&mut self, run_id: &RunId) -> String {
        match self.fork(run_id, None, true) {
            Err(DaemonError::Rejected(message)) => message,
            other => panic!("expected a rejection, got {other:?}"),
        }
    }
}

/// A run or stages as JSON, to compare them whole.
fn as_json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn a_fork_copies_the_plan_with_queued_unfinished_stages_and_leaves_the_source_alone() {
    let mut f = Fixture::new("copy");
    let parent = f.plan("Parent", None);
    let sibling = f.plan("Sibling", Some(&parent));
    let source = f.plan("Source", Some(&parent));
    let settings = PlanSettings {
        granularity: PlanningGranularity::Focused,
        max_workers: Some(2),
        auto_accept_stages: Some(true),
        ..Fixture::settings()
    };
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: source.clone(),
            settings,
        })
        .unwrap();
    f.daemon
        .execute(Command::RunSetNotes {
            run_id: source.clone(),
            notes: "Never edit generated files.".into(),
            by: None,
        })
        .unwrap();
    f.daemon
        .execute(Command::RunEdit {
            by: None,
            run_id: source.clone(),
            title: None,
            parent: None,
            waits: Some(vec![PlanWaitSpec {
                run_id: sibling.clone(),
                until: WaitUntil::Done,
            }]),
        })
        .unwrap();
    f.daemon
        .journal
        .append(&Event::RunWaitReleased {
            run_id: source.clone(),
            wait_for: sibling.clone(),
            at: "5".into(),
        })
        .unwrap();
    f.stage(&source, "done-gate", StageStatus::Done, true);
    f.stage(&source, "running", StageStatus::Running, true);
    f.stage(&source, "failed-group", StageStatus::Failed, true);
    f.stage(&source, "queued-group", StageStatus::Queued, true);
    f.stage(&source, "proposed", StageStatus::Queued, false);
    // The daemon's own Verify plan stage is never copied.
    f.daemon
        .journal
        .append(&Event::StageAdded {
            run_id: source.clone(),
            stage: Stage {
                id: StageId("verify".into()),
                kind: StageKind::Verify,
                title: "Verify plan".into(),
                auto_added: true,
                runs_on: None,
                cloud_primary: None,
                local_reason: None,
                ..f.stages(&source)[0].clone()
            },
            after: None,
        })
        .unwrap();
    // The running stage's worker has an unmerged commit; the plan branch
    // has a merged one.
    let worker = f.start_worker(&source, "running");
    let unmerged = Fixture::commit(&worker, "worker.txt", "unmerged\n");
    let merged = Fixture::commit(&f.plan_worktree(&source), "done.txt", "done\n");
    let source_run = as_json(&f.run(&source));
    let source_stages = as_json(&f.stages(&source));

    let fork = f.fork(&source, None, true).unwrap();

    // The source is unchanged.
    assert_eq!(as_json(&f.run(&source)), source_run);
    assert_eq!(as_json(&f.stages(&source)), source_stages);
    let run = f.run(&fork);
    let src = f.run(&source);
    assert_eq!(run.title, "Source (fork)");
    assert_eq!(run.root, src.root);
    assert_eq!(run.settings, src.settings);
    assert_eq!(run.notes, "Never edit generated files.");
    assert_eq!(run.parent, Some(parent.clone()), "a sibling of its source");
    assert_eq!(run.waits, src.waits);
    assert_eq!(run.waits[0].released_at.as_deref(), Some("5"));
    assert_eq!(run.base_branches, src.base_branches);
    assert!(run.paused, "the fork starts paused");
    assert_eq!(run.paused_by.as_deref(), Some("user"));
    assert!(run.slider_suggestions.is_empty());
    let origin = run.forked_from.clone().unwrap();
    assert_eq!(origin.run_id, source);
    assert_eq!(origin.title, "Source");
    assert_eq!(
        origin.commits,
        vec![PlanForkCommit {
            repo: String::new(),
            commit: merged.clone(),
        }]
    );
    assert_eq!(origin.done_stages, vec!["done-gate work".to_string()]);

    // Stages in order, new IDs, statuses as the fork sees them.
    let stages = f.stages(&fork);
    let expected = [
        ("done-gate", StageStatus::Done, true),
        ("running", StageStatus::Queued, true),
        ("failed-group", StageStatus::Queued, true),
        ("queued-group", StageStatus::Queued, true),
        ("proposed", StageStatus::Queued, false),
    ];
    assert_eq!(stages.len(), expected.len(), "{stages:?}");
    for (stage, (id, status, accepted)) in stages.iter().zip(expected) {
        assert_ne!(stage.id.0, id, "new stage IDs");
        assert_eq!(stage.title, format!("{id} work"));
        assert_eq!(stage.spec, format!("{id} spec"));
        assert_eq!(stage.status, status, "{id}");
        assert_eq!(stage.accepted, accepted, "{id}");
        assert_eq!(stage.gate, id.contains("gate"));
        assert_eq!(
            stage.parallel_group.as_deref(),
            id.contains("group").then_some("g")
        );
        assert_eq!(stage.test_level, Some(TestLevel::Affected));
        assert_eq!(stage.test_level_reason, format!("{id} reason"));
        assert_eq!(stage.owner, None);
        assert_eq!(stage.risk_accepted, None);
        assert!(!stage.auto_added);
        if status == StageStatus::Queued {
            assert_eq!((stage.progress, stage.done_items), (0.0, 0));
        } else {
            assert_eq!((stage.progress, stage.done_items), (1.0, 1));
        }
    }
    assert!(f.daemon.journal.attempts_of_run(&fork).unwrap().is_empty());

    // Its plan branch starts at the source tip, with the same base commit.
    let fork_branch = run.branches[0].clone();
    let source_branch = src.branches[0].clone();
    assert_eq!(
        fork_branch.plan_branch,
        plan_branch_in(&f.daemon.instance_id, &fork.0)
    );
    assert_eq!(fork_branch.base_branch, source_branch.base_branch);
    assert_eq!(fork_branch.forked_from, source_branch.forked_from);
    assert_eq!(fork_branch.landed, None);
    assert_eq!(f.tip(&fork), merged);
    assert_eq!(
        worktrees::current_branch(Path::new(&fork_branch.worktree)).as_deref(),
        Some(fork_branch.plan_branch.as_str())
    );
    assert!(!worktrees::is_merged_into(
        &f.repo,
        &unmerged,
        &fork_branch.plan_branch
    ));

    // Later source commits stay out of the fork.
    let later = Fixture::commit(&f.plan_worktree(&source), "later.txt", "later\n");
    assert_eq!(f.tip(&fork), merged);
    assert!(!worktrees::is_merged_into(
        &f.repo,
        &later,
        &fork_branch.plan_branch
    ));

    // The lineage survives a replay.
    f.daemon.journal.rebuild_projections().unwrap();
    let replayed = f.run(&fork);
    assert_eq!(replayed.forked_from, Some(origin));
    assert_eq!(replayed.branches, run.branches);
    assert!(replayed.paused);
    assert_eq!(as_json(&f.stages(&fork)), as_json(&stages));
}

#[test]
fn done_only_copies_the_done_stages_and_a_parent_fork_leaves_its_subplans() {
    let mut f = Fixture::new("done-only");
    let source = f.plan("Source", None);
    let child = f.plan("Child", Some(&source));
    f.stage(&child, "child-stage", StageStatus::Done, true);
    f.stage(&source, "first", StageStatus::Done, true);
    f.stage(&source, "second", StageStatus::Running, true);
    f.stage(&source, "third", StageStatus::Done, true);
    f.stage(&source, "skipped", StageStatus::Skipped, true);
    f.stage(&source, "proposed", StageStatus::Queued, false);

    let fork = f.fork(&source, Some("Try B"), false).unwrap();
    let run = f.run(&fork);
    assert_eq!(run.title, "Try B");
    assert_eq!(run.parent, None);
    let titles: Vec<(String, StageStatus)> = f
        .stages(&fork)
        .into_iter()
        .map(|stage| (stage.title, stage.status))
        .collect();
    assert_eq!(
        titles,
        vec![
            ("first work".to_string(), StageStatus::Done),
            ("third work".to_string(), StageStatus::Done),
        ]
    );
    // Never dispatched: the source had no plan branch, so the fork has none.
    assert!(run.branches.is_empty());
    assert_eq!(run.forked_from.unwrap().commits, Vec::new());
    // Subplans stay with the source.
    assert!(family::children_of(&f.daemon.journal.runs().unwrap(), &fork).is_empty());

    // Without --done-only, a skipped stage stays skipped.
    let all = f.fork(&source, None, true).unwrap();
    let statuses: Vec<StageStatus> = f
        .stages(&all)
        .into_iter()
        .map(|stage| stage.status)
        .collect();
    assert_eq!(
        statuses,
        vec![
            StageStatus::Done,
            StageStatus::Queued,
            StageStatus::Done,
            StageStatus::Skipped,
            StageStatus::Queued,
        ]
    );
}

#[test]
fn sessions_archived_and_unknown_plans_are_refused() {
    let mut f = Fixture::new("refuse");
    let plan = f.plan("Plan", None);
    let unknown = f.rejection(&RunId("run-404".into()));
    assert!(unknown.contains("unknown run run-404"), "{unknown}");

    let session = RunId("run-session-1".into());
    let mut run = f.run(&plan);
    run.id = session.clone();
    run.kind = RunKind::Session;
    run.session = Some(SessionInfo {
        mode: SessionMode::Main,
        agent_cli: None,
        cwd: run.root.clone(),
        state: SessionState::Open,
    });
    f.daemon
        .journal
        .append(&Event::SessionCreated { run })
        .unwrap();
    let message = f.rejection(&session);
    assert!(message.contains("is a session"), "{message}");

    f.daemon
        .execute(Command::RunSetArchived {
            run_id: plan.clone(),
            archived: true,
        })
        .unwrap();
    let message = f.rejection(&plan);
    assert!(message.contains("archived"), "{message}");
    assert_eq!(
        f.daemon.journal.runs().unwrap().len(),
        2,
        "nothing was forked"
    );
}

#[test]
fn the_fork_and_its_source_land_one_after_the_other_in_either_order() {
    for fork_first in [false, true] {
        let mut f = Fixture::new(if fork_first {
            "land-fork"
        } else {
            "land-source"
        });
        let source = f.plan("Source", None);
        f.stage(&source, "done", StageStatus::Done, true);
        f.daemon.ensure_plan_branch(&source, None).unwrap();
        let shared = Fixture::commit(&f.plan_worktree(&source), "shared.txt", "shared\n");
        let fork = f.fork(&source, None, true).unwrap();
        let ours = Fixture::commit(&f.plan_worktree(&source), "source.txt", "source\n");
        let theirs = Fixture::commit(&f.plan_worktree(&fork), "fork.txt", "fork\n");
        let order = if fork_first {
            [fork.clone(), source.clone()]
        } else {
            [source.clone(), fork.clone()]
        };
        for run_id in &order {
            f.land(run_id);
            let landed = f.run(run_id).branches[0].landed.clone();
            assert!(landed.is_some(), "{} landed", run_id.0);
        }
        for commit in [&shared, &ours, &theirs] {
            assert!(
                worktrees::is_merged_into(&f.repo, commit, "main"),
                "{commit} on main (fork first: {fork_first})"
            );
        }
        for file in ["shared.txt", "source.txt", "fork.txt"] {
            assert!(f.repo.join(file).is_file(), "{file} in the checkout");
        }
    }
}

#[test]
fn orchestrator_context_says_the_plan_was_forked_and_what_was_done() {
    let mut f = Fixture::new("context");
    let source = f.plan("Checkout flow", None);
    f.stage(&source, "design", StageStatus::Done, true);
    f.stage(&source, "build", StageStatus::Running, true);
    let fork = f.fork(&source, None, true).unwrap();
    let snapshot = f.daemon.snapshot().unwrap();
    let prompt_of = |run_id: &RunId| {
        let run = family::find_run(&snapshot.runs, run_id).unwrap().clone();
        let ctx = f.daemon.plan_context(&snapshot, &run);
        orchestrator_context_prompt(&run.id, &run.title, &run.root, run.settings, &ctx)
    };
    let prompt = prompt_of(&fork);
    assert!(
        prompt.contains(&format!(
            "forked from \"Checkout flow\" ({}); the stages done then were: \"design work\".",
            source.0
        )),
        "{prompt}"
    );
    assert!(prompt.contains("started paused"), "{prompt}");
    assert!(!prompt_of(&source).contains("Forked from"));
}

#[test]
fn knowledge_proposed_on_the_source_branch_follows_its_commit_into_the_fork() {
    let mut f = Fixture::new("knowledge");
    let source = f.plan("Source", None);
    let other = f.plan("Other", None);
    f.stage(&source, "done", StageStatus::Done, true);
    f.daemon.ensure_plan_branch(&source, None).unwrap();
    Fixture::commit(&f.plan_worktree(&source), "dev.cjs", "dev()\n");
    let propose = |f: &mut Fixture, title: &str| {
        let proposed = f
            .daemon
            .propose_knowledge(Command::KnowledgePropose {
                run_id: source.clone(),
                agent_id: None,
                attempt_id: None,
                target: None,
                retire: false,
                section: KnowledgeSection::Environment,
                title: title.into(),
                body: format!("{title}: how it works on this branch"),
                paths: vec![],
                repos: vec![],
                risky: None,
                test_commands: None,
                reason: "had to discover it; ran it".into(),
                anchors: KnowledgeAnchors::default(),
                scope: None,
            })
            .unwrap();
        f.daemon
            .execute(Command::KnowledgeResolve {
                proposal_id: proposed.proposal_id,
                accept: true,
                by: None,
                edit: None,
                note: None,
            })
            .unwrap();
    };
    propose(&mut f, "Start the dev server");
    let fork = f.fork(&source, None, true).unwrap();
    // A later entry on a later source commit stays with the source.
    Fixture::commit(&f.plan_worktree(&source), "later.txt", "later\n");
    propose(&mut f, "Run the later thing");

    let block = |f: &Fixture, run_id: &RunId| {
        let snapshot = f.daemon.snapshot().unwrap();
        let run = family::find_run(&snapshot.runs, run_id).unwrap().clone();
        f.daemon
            .knowledge_block(&snapshot, &run, Audience::Worker, None)
    };
    let fork_block = block(&f, &fork);
    assert!(fork_block.contains("Start the dev server"), "{fork_block}");
    assert!(!fork_block.contains("Run the later thing"), "{fork_block}");
    assert!(block(&f, &source).contains("Run the later thing"));
    assert!(!block(&f, &other).contains("Start the dev server"));

    // The source's branch goes unlanded: the fork, which has the commit,
    // takes the entry over instead of it being retired.
    let source_plan = f.run(&source).branches[0].clone();
    worktrees::remove(&f.repo, Path::new(&source_plan.worktree), true).unwrap();
    git(&f.repo, &["branch", "-D", &source_plan.plan_branch]);
    f.daemon.sync_knowledge_origins().unwrap();
    let entries = f.daemon.snapshot().unwrap().knowledge;
    let kept = entries
        .iter()
        .find(|entry| entry.title == "Start the dev server")
        .unwrap();
    assert_eq!(kept.status, KnowledgeStatus::Active);
    assert_eq!(kept.origin.as_ref().unwrap().run_id, fork);
    // The one the fork lacks goes to the Coordinator to release or retire.
    let gone = entries
        .iter()
        .find(|entry| entry.title == "Run the later thing")
        .unwrap();
    assert_eq!(gone.status, KnowledgeStatus::Active);
    assert!(gone.release_asked.is_some());
    assert!(block(&f, &fork).contains("Start the dev server"));
    assert!(!block(&f, &fork).contains("Run the later thing"));
}
