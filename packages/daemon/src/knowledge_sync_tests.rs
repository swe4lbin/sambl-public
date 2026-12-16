//! Knowledge in step with the base branch (`knowledge_sync`,
//! `knowledge_review`), against a temp Git repo: an entry proposed on a plan
//! branch follows its code until the plan lands, anchors are validated, and
//! a landing opens one review of all knowledge. Plans are manual and no
//! agent process ever starts: workers and orchestrators exist only in the
//! journal.

use crate::knowledge::Audience;
use crate::knowledge_review::{changed_symbols, link_matches, review_items, Changes};
use crate::*;
use sambl_natives::scratch::TempGuard;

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

pub(crate) fn no_final_verification() -> TestingSettings {
    TestingSettings {
        final_verification: FinalVerification {
            mode: Some(FinalVerificationMode::None),
            when: None,
            scope: None,
        },
        ..TestingSettings::default()
    }
}

/// One plan of the fixture with a running stage in an isolated worker
/// checkout, its worker known to the journal only.
pub(crate) struct Plan {
    pub(crate) run_id: RunId,
    pub(crate) attempt_id: String,
    pub(crate) agent: AgentId,
    pub(crate) cwd: PathBuf,
}

pub(crate) struct Fixture {
    pub(crate) repo: PathBuf,
    pub(crate) daemon: Daemon,
    pub(crate) workspace_id: String,
    pub(crate) plans: Vec<Plan>,
    /// Last, so it is removed after the daemon is gone.
    _dir: TempGuard,
}

impl Fixture {
    pub(crate) fn new(tag: &str) -> Self {
        Self::build(tag, false)
    }

    /// [`Self::new`] over a journal file, which a second reader can open
    /// (the off-lock origin sync).
    pub(crate) fn on_disk(tag: &str) -> Self {
        Self::build(tag, true)
    }

    fn build(tag: &str, on_disk: bool) -> Self {
        let dir = TempGuard::unique(&format!("kn-sync-{tag}"));
        let repo = dir.join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(repo.join("scripts")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "kn@example.invalid"]);
        git(&repo, &["config", "user.name", "kn"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("readme.md"), "a\n").unwrap();
        std::fs::write(repo.join("src/app.js"), "start()\n").unwrap();
        std::fs::write(repo.join("scripts/shots.mjs"), "shoot()\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let mut daemon = if on_disk {
            Daemon::open(&dir.join("journal.db")).unwrap()
        } else {
            Daemon::in_memory().unwrap()
        };
        daemon.set_worktree_root(dir.join("worktrees"));
        let workspace_id = workspace_key(&repo.to_string_lossy(), &RunId("x".into()));
        Self {
            repo,
            daemon,
            workspace_id,
            plans: Vec::new(),
            _dir: dir,
        }
    }

    /// A manual isolated plan with one running stage and its worker
    /// checkout (`parent` makes it a subplan).
    pub(crate) fn plan(&mut self, name: &str, parent: Option<&RunId>) -> usize {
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
        let run = self.daemon.journal.runs().unwrap().pop().unwrap();
        self.daemon
            .execute(Command::RunSetSettings {
                run_id: run.id.clone(),
                settings: PlanSettings {
                    worktree_policy: WorktreePolicy::Isolated,
                    start_policy: StartPolicy::Manual,
                    testing: no_final_verification(),
                    ..PlanSettings::default()
                },
            })
            .unwrap();
        let stage_id = StageId(format!("stage-{name}"));
        self.daemon
            .journal
            .append(&Event::StageAdded {
                run_id: run.id.clone(),
                stage: Stage {
                    auto_accepted: false,
                    id: stage_id.clone(),
                    kind: StageKind::Implementor,
                    title: format!("{name} work"),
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
        let attempt_id = format!("attempt-{name}");
        self.daemon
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
            self.daemon
                .prepare_worker_checkout(&run.id, &attempt_id)
                .unwrap(),
        );
        let agent = AgentId(format!("agent-{name}"));
        let level = self.daemon.attempt_test_level(&run.id, &stage_id);
        self.daemon
            .journal
            .append(&Event::AttemptStarted {
                attempt_id: attempt_id.clone(),
                agent_id: Some(agent.clone()),
                started_at: "1".into(),
                test_level: level,
            })
            .unwrap();
        self.plans.push(Plan {
            run_id: run.id,
            attempt_id,
            agent,
            cwd,
        });
        self.plans.len() - 1
    }

    pub(crate) fn run_id(&self, plan: usize) -> RunId {
        self.plans[plan].run_id.clone()
    }

    pub(crate) fn commit(&self, plan: usize, file: &str, text: &str) {
        let cwd = &self.plans[plan].cwd;
        if let Some(parent) = cwd.join(file).parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(cwd.join(file), text).unwrap();
        git(cwd, &["add", "."]);
        git(cwd, &["commit", "-q", "-m", &format!("change {file}")]);
    }

    /// The plan's worker proposes; the user accepts. Returns the entry id.
    pub(crate) fn propose_and_accept(
        &mut self,
        plan: usize,
        target: Option<&str>,
        section: KnowledgeSection,
        title: &str,
        anchors: KnowledgeAnchors,
    ) -> String {
        let proposed = self
            .daemon
            .propose_knowledge(Command::KnowledgePropose {
                run_id: self.run_id(plan),
                agent_id: Some(self.plans[plan].agent.clone()),
                attempt_id: None,
                target: target.map(|id| KnowledgeId(id.into())),
                retire: false,
                section,
                title: title.into(),
                body: format!("{title}: how it works on this branch"),
                paths: vec![],
                repos: vec![],
                risky: None,
                test_commands: None,
                reason: "had to discover it; ran it".into(),
                anchors,
                scope: None,
            })
            .unwrap();
        self.daemon
            .execute(Command::KnowledgeResolve {
                proposal_id: proposed.proposal_id,
                accept: true,
                by: None,
                edit: None,
                note: None,
            })
            .unwrap();
        let snapshot = self.daemon.snapshot().unwrap();
        match target {
            Some(id) => id.to_string(),
            None => snapshot.knowledge.last().unwrap().id.0.clone(),
        }
    }

    /// A user-written entry (no origin).
    pub(crate) fn write(
        &mut self,
        section: KnowledgeSection,
        title: &str,
        paths: &[&str],
        anchors: KnowledgeAnchors,
    ) -> String {
        self.daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: self.workspace_id.clone(),
                entry_id: None,
                section,
                title: title.into(),
                body: format!("{title} body"),
                paths: paths.iter().map(|path| path.to_string()).collect(),
                repos: vec![],
                risky: None,
                test_commands: None,
                retire: false,
                by: None,
                anchors,
                scope: None,
            })
            .unwrap();
        self.daemon
            .snapshot()
            .unwrap()
            .knowledge
            .last()
            .unwrap()
            .id
            .0
            .clone()
    }

    pub(crate) fn entry(&self, id: &str) -> KnowledgeEntry {
        self.daemon
            .snapshot()
            .unwrap()
            .knowledge
            .into_iter()
            .find(|entry| entry.id.0 == id)
            .unwrap()
    }

    /// The worker block a new worker of `plan` would get.
    pub(crate) fn block_for(&self, plan: usize) -> String {
        let snapshot = self.daemon.snapshot().unwrap();
        let run = family::find_run(&snapshot.runs, &self.run_id(plan))
            .unwrap()
            .clone();
        self.daemon
            .knowledge_block(&snapshot, &run, Audience::Worker, None)
    }

    pub(crate) fn done(&mut self, plan: usize, summary: &str) {
        let plan = &self.plans[plan];
        self.daemon
            .execute(Command::WorkerDone {
                run_id: plan.run_id.clone(),
                attempt_id: plan.attempt_id.clone(),
                agent_id: plan.agent.clone(),
                outcome: AttemptStatus::Succeeded,
                summary: summary.into(),
                handover: None,
            })
            .unwrap();
    }

    pub(crate) fn land(&mut self, plan: usize) {
        let run_id = self.run_id(plan);
        let preview = self.daemon.land_preview(&run_id, None).unwrap();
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
                run_id,
                repos: None,
                expect,
                skip_verify: None,
                allow_failed: None,
                by: None,
            })
            .unwrap();
    }

    /// An orchestrator of `plan`, journaled but never started.
    pub(crate) fn orchestrator(&mut self, plan: usize) -> AgentId {
        let run_id = self.run_id(plan);
        let agent = AgentId(format!("agent-orch-{}", run_id.0));
        let pane_id = PaneId(format!("pane-orch-{}", run_id.0));
        self.daemon
            .journal
            .append(&Event::AgentSpawned {
                agent: Agent {
                    id: agent.clone(),
                    profile: "claude".into(),
                    run_id: run_id.clone(),
                    pane_id: pane_id.clone(),
                },
                pane: Pane {
                    sleeping: None,
                    trust_accepted: None,
                    usage_limit: None,
                    id: pane_id,
                    run_id,
                    title: "Orchestrator".into(),
                    restart: None,
                    account_move: None,
                },
            })
            .unwrap();
        agent
    }

    pub(crate) fn mark(
        &mut self,
        id: &str,
        by: Option<&AgentId>,
        evidence: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        self.daemon.execute(Command::KnowledgeMark {
            entry_id: KnowledgeId(id.into()),
            verify: true,
            stale_reason: None,
            by: by.cloned(),
            evidence: evidence.map(str::to_string),
        })
    }

    pub(crate) fn review(&self, plan: usize) -> Option<KnowledgeReview> {
        let run_id = self.run_id(plan);
        self.daemon
            .snapshot()
            .unwrap()
            .knowledge_reviews
            .into_iter()
            .find(|review| review.run_id == run_id)
    }

    pub(crate) fn messages(&self, plan: usize, kind: &str) -> Vec<OrchestrationMessage> {
        let run_id = self.run_id(plan);
        self.daemon
            .journal
            .messages()
            .unwrap()
            .into_iter()
            .filter(|message| message.run_id == run_id && message.message_type == kind)
            .collect()
    }
}

pub(crate) fn cli(verb: &str) -> KnowledgeAnchors {
    KnowledgeAnchors {
        cli: vec![verb.into()],
        ..Default::default()
    }
}

pub(crate) fn setting(key: &str) -> KnowledgeAnchors {
    KnowledgeAnchors {
        settings: vec![key.into()],
        ..Default::default()
    }
}

pub(crate) fn command(text: &str) -> KnowledgeAnchors {
    KnowledgeAnchors {
        commands: vec![text.into()],
        ..Default::default()
    }
}

pub(crate) fn refusal(result: Result<impl std::fmt::Debug, DaemonError>) -> String {
    match result {
        Err(DaemonError::Rejected(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn knowledge_from_a_plan_branch_follows_its_code_until_it_lands() {
    let mut f = Fixture::new("follows");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let old = f.write(
        KnowledgeSection::Run,
        "Start the app",
        &["src/app.js"],
        KnowledgeAnchors::default(),
    );
    f.commit(a, "src/feature.js", "feature()\n");
    let new = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Test,
        "Feature check",
        command("node src/feature.js"),
    );
    // Replaced on plan a's branch: other plans keep the old version.
    f.propose_and_accept(
        a,
        Some(&old),
        KnowledgeSection::Run,
        "Start the app with the feature",
        command("node src/app.js --feature"),
    );
    let entry = f.entry(&new);
    let origin = entry.origin.clone().expect("proposed on a plan branch");
    assert_eq!(origin.run_id, f.run_id(a));
    assert!(origin.pending());
    assert_eq!(
        origin.commit,
        git(&f.plans[a].cwd, &["rev-parse", "HEAD"]),
        "the proposer's checkout HEAD"
    );
    let replaced = f.entry(&old);
    assert_eq!(
        replaced.landed_version.as_ref().unwrap().title,
        "Start the app",
        "the version other plans see"
    );

    // The origin plan (and a subplan) see it, marked; plan b does not.
    let own = f.block_for(a);
    assert!(
        own.contains(&format!(
            "- [{new}] PENDING LANDING (proposed on the branch of plan {}",
            origin.run_id.0
        )),
        "{own}"
    );
    assert!(own.contains("Start the app with the feature"));
    let sub = f.plan("sub", Some(&origin.run_id));
    assert!(f
        .block_for(sub)
        .contains(&format!("[{new}] PENDING LANDING")));
    let other = f.block_for(b);
    assert!(!other.contains(&new), "{other}");
    assert!(
        other.contains(&format!("- [{old}] Start the app: Start the app body")),
        "{other}"
    );
    assert!(!other.contains("with the feature"));

    // Merged into main by hand: the ancestry check shows it to b normally,
    // before anything settles the origin.
    f.done(a, "feature added");
    let run_a = f.daemon.run_by_id(&f.run_id(a)).unwrap();
    let plan_branch = run_a.branches[0].plan_branch.clone();
    let main_before = git(&f.repo, &["rev-parse", "main"]);
    git(&f.repo, &["merge", "-q", "--ff-only", &plan_branch]);
    let other = f.block_for(b);
    assert!(
        other.contains(&format!("- [{new}] Feature check:")),
        "{other}"
    );
    assert!(!other.contains("PENDING LANDING"));
    assert!(f.entry(&new).origin.unwrap().pending());
    git(&f.repo, &["reset", "-q", "--hard", &main_before]);
    assert!(!f.block_for(b).contains(&new));

    // Landing makes both workspace-wide (journaled).
    f.land(a);
    let landed = f.entry(&new);
    assert!(landed.origin.as_ref().unwrap().landed_at.is_some());
    assert!(f.entry(&old).landed_version.is_none());
    let other = f.block_for(b);
    assert!(
        other.contains(&format!("- [{new}] Feature check:")),
        "{other}"
    );
    assert!(other.contains("Start the app with the feature"));
    assert!(!other.contains("PENDING LANDING"));
}

/// Since 2026-11-21 the Coordinator is asked first; undecided after
/// `KNOWLEDGE_RELEASE_WAIT_DAYS` the entries settle as before.
#[test]
fn knowledge_of_a_plan_whose_branch_is_deleted_unlanded_is_retired() {
    let mut f = Fixture::new("orphan");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let kept = f.write(KnowledgeSection::Setup, "Install", &[], command("npm ci"));
    f.commit(a, "src/new.js", "x\n");
    let new = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Setup,
        "New tool",
        command("npm run new"),
    );
    f.propose_and_accept(
        a,
        Some(&kept),
        KnowledgeSection::Setup,
        "Install twice",
        command("npm ci && npm ci"),
    );
    // Nothing settles while the branch is there.
    assert!(f.daemon.sync_knowledge_origins().unwrap().is_empty());
    // The plan is discarded: its branch goes, unlanded.
    let run = f.daemon.run_by_id(&f.run_id(a)).unwrap();
    let plan = run.branches[0].clone();
    f.daemon
        .journal
        .append(&Event::PlanBranchDeleted {
            run_id: run.id.clone(),
            repo: plan.repo.clone(),
            plan_branch: plan.plan_branch.clone(),
            sha: String::new(),
        })
        .unwrap();
    f.daemon.sync_knowledge_origins().unwrap();
    assert!(f.entry(&new).release_asked.is_some());
    assert_eq!(f.entry(&new).status, KnowledgeStatus::Active);
    assert!(!f.block_for(b).contains(&new), "hidden until decided");
    let snapshot = f.daemon.journal.snapshot().unwrap();
    let settled = crate::knowledge_sync::origin_sync(&snapshot, "99999999999999");
    assert_eq!(settled.len(), 2);
    f.daemon.apply_origin_sync(settled).unwrap();
    let retired = f.entry(&new);
    assert_eq!(retired.status, KnowledgeStatus::Retired);
    let reason = retired.retired_reason.unwrap();
    assert!(reason.contains("was deleted before it landed"), "{reason}");
    // A replacement made there gives way to the version it replaced.
    let restored = f.entry(&kept);
    assert_eq!(restored.status, KnowledgeStatus::Active);
    assert_eq!(restored.title, "Install");
    assert!(restored.origin.is_none() && restored.landed_version.is_none());
    let other = f.block_for(b);
    assert!(other.contains(&format!("- [{kept}] Install:")));
    assert!(!other.contains(&new));
    // Settled: later syncs write nothing more.
    assert!(f.daemon.sync_knowledge_origins().unwrap().is_empty());
}

/// The serving daemon's periodic sync runs its snapshot and Git without
/// the daemon lock (`OriginSync`), then journals the outcome under it: an
/// entry changed meanwhile is left as it is, and the next sync settles it.
#[test]
fn an_origin_sync_outside_the_lock_skips_entries_changed_meanwhile() {
    let mut f = Fixture::new("off-lock");
    let a = f.plan("a", None);
    f.commit(a, "src/new.js", "x\n");
    let new = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Setup,
        "New tool",
        command("npm run new"),
    );
    let run = f.daemon.run_by_id(&f.run_id(a)).unwrap();
    let plan = run.branches[0].clone();
    f.daemon
        .journal
        .append(&Event::PlanBranchDeleted {
            run_id: run.id.clone(),
            repo: plan.repo.clone(),
            plan_branch: plan.plan_branch.clone(),
            sha: String::new(),
        })
        .unwrap();
    // The Coordinator was asked long ago and never decided.
    f.daemon.sync_knowledge_origins().unwrap();
    assert!(f.entry(&new).release_asked.is_some());
    let snapshot = f.daemon.journal.snapshot().unwrap();
    let settled = crate::knowledge_sync::origin_sync(&snapshot, "99999999999998");
    assert_eq!(settled.len(), 1);
    // Edited while the sync ran: not overwritten.
    let before = f.entry(&new);
    f.daemon
        .journal
        .append(&Event::KnowledgeEntryWritten {
            entry: Box::new(KnowledgeEntry {
                title: "New tool, edited".into(),
                version: before.version + 1,
                ..before
            }),
        })
        .unwrap();
    assert!(f.daemon.apply_origin_sync(settled).unwrap().is_empty());
    let edited = f.entry(&new);
    assert_eq!(edited.title, "New tool, edited");
    assert_eq!(edited.status, KnowledgeStatus::Active);
    // The next sync, on what the journal holds now, settles it.
    let snapshot = f.daemon.journal.snapshot().unwrap();
    let settled = crate::knowledge_sync::origin_sync(&snapshot, "99999999999999");
    assert_eq!(f.daemon.apply_origin_sync(settled).unwrap().len(), 1);
    let retired = f.entry(&new);
    assert_eq!(retired.status, KnowledgeStatus::Retired);
    assert_eq!(retired.title, "New tool, edited");
}

/// A serving daemon lands stepwise (`http::Shared`): the origin sync after
/// the landing runs its snapshot and Git without the daemon lock, and its
/// outcome is journaled all the same.
#[test]
fn landing_while_serving_syncs_origins_outside_the_lock() {
    let mut f = Fixture::on_disk("land-off-lock");
    let a = f.plan("a", None);
    f.commit(a, "src/feature.js", "feature()\n");
    let new = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Setup,
        "Feature check",
        command("npm run feature"),
    );
    f.done(a, "feature added");
    assert!(f.entry(&new).origin.unwrap().pending());

    let run_id = f.run_id(a);
    let preview = f.daemon.land_preview(&run_id, None).unwrap();
    let expect = preview
        .repos
        .iter()
        .map(|repo| LandExpectation {
            repo: repo.repo.clone(),
            base_sha: repo.base_sha.clone(),
            plan_sha: repo.plan_sha.clone(),
        })
        .collect();
    let daemon = std::mem::replace(&mut f.daemon, Daemon::in_memory().unwrap());
    let shared = std::sync::Arc::new(std::sync::Mutex::new(daemon));
    crate::landing::execute(
        &mut crate::http::Shared(&shared),
        Command::RunLand {
            run_id,
            repos: None,
            expect,
            skip_verify: None,
            allow_failed: None,
            by: None,
        },
    )
    .unwrap();
    f.daemon = std::sync::Arc::try_unwrap(shared)
        .ok()
        .unwrap()
        .into_inner()
        .unwrap();

    let landed = f.entry(&new);
    assert!(landed.origin.as_ref().unwrap().landed_at.is_some());
}

#[test]
fn proposals_declare_their_links_and_anchors_are_checked() {
    let mut f = Fixture::new("anchors");
    let a = f.plan("a", None);
    let propose = |f: &mut Fixture, section, paths: Vec<String>, anchors| {
        f.daemon.propose_knowledge(Command::KnowledgePropose {
            run_id: f.run_id(a),
            agent_id: Some(f.plans[a].agent.clone()),
            attempt_id: None,
            target: None,
            retire: false,
            section,
            title: "Headless tests".into(),
            body: "run `npm test -- --headless`".into(),
            paths,
            repos: vec![],
            risky: None,
            test_commands: None,
            reason: "ran it".into(),
            anchors,
            scope: None,
        })
    };
    for section in [
        KnowledgeSection::Setup,
        KnowledgeSection::Run,
        KnowledgeSection::Test,
    ] {
        let message = refusal(propose(
            &mut f,
            section,
            vec![],
            KnowledgeAnchors::default(),
        ));
        assert!(
            message.contains(&format!(
                "a {} proposal must declare what it depends on",
                section.as_str()
            )) && message.contains("--path")
                && message.contains("--cli")
                && message.contains("--setting")
                && message.contains("--command"),
            "{message}"
        );
    }
    // Other sections need none; a path or any anchor is enough.
    propose(
        &mut f,
        KnowledgeSection::Environment,
        vec![],
        KnowledgeAnchors::default(),
    )
    .unwrap();
    propose(
        &mut f,
        KnowledgeSection::Test,
        vec!["package.json".into()],
        KnowledgeAnchors::default(),
    )
    .unwrap();
    let ok = propose(
        &mut f,
        KnowledgeSection::Setup,
        vec![],
        KnowledgeAnchors {
            cli: vec![" sambl plan edit ".into(), "sambl plan edit".into()],
            settings: vec!["memory_limit_mb".into(), " ".into()],
            commands: vec![],
        },
    )
    .unwrap();
    let proposal = f
        .daemon
        .snapshot()
        .unwrap()
        .knowledge_proposals
        .into_iter()
        .find(|proposal| proposal.id == ok.proposal_id)
        .unwrap();
    assert_eq!(proposal.anchors.cli, vec!["sambl plan edit".to_string()]);
    assert_eq!(
        proposal.anchors.settings,
        vec!["memory_limit_mb".to_string()]
    );
    // One line each, and never a secret.
    let message = refusal(propose(
        &mut f,
        KnowledgeSection::Run,
        vec![],
        command("a\nb"),
    ));
    assert!(message.contains("one line"), "{message}");
    let message = refusal(propose(
        &mut f,
        KnowledgeSection::Run,
        vec![],
        command("DB_PASSWORD=hunter22 npm start"),
    ));
    assert!(message.contains("secret"), "{message}");
    // The user's own writes are not held to it.
    f.write(
        KnowledgeSection::Run,
        "Start",
        &[],
        KnowledgeAnchors::default(),
    );
}

#[test]
fn landing_reviews_all_knowledge_and_the_review_records_outcomes() {
    let mut f = Fixture::new("review");
    let a = f.plan("a", None);
    let orchestrator = f.orchestrator(a);
    let by_path = f.write(
        KnowledgeSection::Run,
        "Start the app",
        &["src/app.js"],
        KnowledgeAnchors::default(),
    );
    let by_cli = f.write(
        KnowledgeSection::Setup,
        "Edit plans",
        &[],
        cli("sambl plan edit"),
    );
    let by_setting = f.write(
        KnowledgeSection::Test,
        "Memory limit",
        &[],
        setting("memory_limit_mb"),
    );
    let by_script = f.write(
        KnowledgeSection::Screenshots,
        "Shots",
        &[],
        command("node scripts/shots.mjs"),
    );
    let unlinked = f.write(
        KnowledgeSection::Environment,
        "Swedish Windows",
        &[],
        KnowledgeAnchors::default(),
    );
    let unmatched = f.write(
        KnowledgeSection::Test,
        "Other key",
        &[],
        setting("memory_limit"),
    );
    let retired_here = f.write(
        KnowledgeSection::Git,
        "Old branch names",
        &[],
        KnowledgeAnchors::default(),
    );
    std::thread::sleep(std::time::Duration::from_millis(5));
    f.commit(a, "src/app.js", "start({ fast: true })\n");
    f.commit(
        a,
        "docs/cli.txt",
        "usage: sambl plan edit --run <id> --title <t>\n",
    );
    f.commit(
        a,
        "src/settings.rs",
        "pub struct Limits {\n    pub memory_limit_mb: u64,\n}\n",
    );
    f.commit(a, "scripts/shots.mjs", "shoot({ all: true })\n");
    f.done(
        a,
        "Fast start and a memory limit setting; shots take all pages.",
    );
    f.land(a);

    let review = f.review(a).expect("landing opens a review");
    assert!(review.is_open());
    assert_eq!(review.trigger, KnowledgeReviewTrigger::Landing);
    let group = |id: &str| {
        review
            .items
            .iter()
            .find(|item| item.entry_id.0 == id)
            .map(|item| (item.group, item.matched.clone()))
            .unwrap()
    };
    assert_eq!(
        group(&by_path),
        (
            KnowledgeReviewGroup::ReVerify,
            vec!["path src/app.js".to_string()]
        )
    );
    assert_eq!(
        group(&by_cli),
        (
            KnowledgeReviewGroup::ReVerify,
            vec!["cli sambl plan edit".to_string()]
        )
    );
    assert_eq!(
        group(&by_setting),
        (
            KnowledgeReviewGroup::ReVerify,
            vec!["setting memory_limit_mb".to_string()]
        )
    );
    assert_eq!(
        group(&by_script),
        (
            KnowledgeReviewGroup::ReVerify,
            vec!["command node scripts/shots.mjs".to_string()]
        )
    );
    assert_eq!(group(&unlinked).0, KnowledgeReviewGroup::Read);
    assert_eq!(
        group(&unmatched).0,
        KnowledgeReviewGroup::Read,
        "whole keys only"
    );
    assert_eq!(group(&retired_here).0, KnowledgeReviewGroup::Read);
    assert!(review
        .changed_files
        .contains(&"src/settings.rs".to_string()));
    assert!(
        review
            .changed_symbols
            .contains(&"memory_limit_mb".to_string()),
        "{:?}",
        review.changed_symbols
    );
    // One task to the Coordinator (after landing, ADR-008), listing both
    // groups.
    let task = f.messages(a, "knowledge_review");
    assert_eq!(task.len(), 1);
    assert_eq!(task[0].to, COORDINATOR_ROLE);
    let body = &task[0].body;
    let reverify_at = body.find("Re-verify on the landed code").unwrap();
    let read_at = body.find("Read and judge").unwrap();
    assert!(body.find(&format!("[{by_cli}]")).unwrap() > reverify_at);
    assert!(body.find(&format!("[{unlinked}]")).unwrap() > read_at);
    assert!(body.contains(&format!(
        "sambl workspace knowledge review --run {} --done",
        f.run_id(a).0
    )));

    // Re-verify entries need evidence from agents.
    let message = refusal(f.mark(&by_path, Some(&orchestrator), None));
    assert!(
        message.contains("re-verify group") && message.contains("--evidence"),
        "{message}"
    );
    f.mark(
        &by_path,
        Some(&orchestrator),
        Some("ran node src/app.js: starts in 1 s"),
    )
    .unwrap();
    f.mark(&unlinked, Some(&orchestrator), None).unwrap();
    f.daemon
        .propose_knowledge(Command::KnowledgePropose {
            run_id: f.run_id(a),
            agent_id: Some(orchestrator.clone()),
            attempt_id: None,
            target: Some(KnowledgeId(retired_here.clone())),
            retire: true,
            section: KnowledgeSection::Git,
            title: String::new(),
            body: String::new(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            reason: "branch names changed in this plan".into(),
            anchors: KnowledgeAnchors::default(),
            scope: None,
        })
        .unwrap();
    f.daemon
        .propose_knowledge(Command::KnowledgePropose {
            run_id: f.run_id(a),
            agent_id: Some(orchestrator.clone()),
            attempt_id: None,
            target: Some(KnowledgeId(by_cli.clone())),
            retire: false,
            section: KnowledgeSection::Setup,
            title: "Edit plans with --title".into(),
            body: "sambl plan edit --run <id> --title <t>".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            reason: "the verb gained --title".into(),
            anchors: cli("sambl plan edit"),
            scope: None,
        })
        .unwrap();
    // `review --run` shows the task with the worker reports and outcomes so far.
    let (_, shown) = f
        .daemon
        .knowledge_review_command(&f.run_id(a), false, false, vec![], None)
        .unwrap();
    let text = shown["task"].as_str().unwrap();
    assert!(
        text.contains("Fast start and a memory limit setting"),
        "{text}"
    );
    assert!(text.contains(&format!("[{by_path}] run: Start the app (matched: path src/app.js) [re-verified: ran node src/app.js")), "{text}");
    // Workers don't close it.
    let worker = f.plans[a].agent.clone();
    let message = refusal(f.daemon.execute(Command::KnowledgeReview {
        run_id: f.run_id(a),
        reopen: false,
        done: true,
        obsolete: vec![],
        by: Some(worker),
    }));
    assert!(message.contains("orchestrator or the user"), "{message}");

    let before = f.daemon.journal.latest_seq().unwrap();
    let seqs = f
        .daemon
        .execute(Command::KnowledgeReview {
            run_id: f.run_id(a),
            reopen: false,
            done: true,
            obsolete: vec!["restart the dev server twice".into()],
            by: Some(orchestrator.clone()),
        })
        .unwrap();
    assert_eq!(seqs.len(), 1, "one journal event");
    let events = f.daemon.journal.read_after(before, 100).unwrap();
    assert!(matches!(&events[0].event, Event::KnowledgeReviewed { .. }));
    let review = f.review(a).unwrap();
    assert!(!review.is_open());
    assert_eq!(
        review.obsolete_workarounds,
        vec!["restart the dev server twice".to_string()]
    );
    let outcome = |id: &str| {
        review
            .items
            .iter()
            .find(|item| item.entry_id.0 == id)
            .unwrap()
            .outcome
            .unwrap()
    };
    assert_eq!(outcome(&by_path), KnowledgeReviewOutcome::ReVerified);
    assert_eq!(outcome(&unlinked), KnowledgeReviewOutcome::Unchanged);
    assert_eq!(outcome(&retired_here), KnowledgeReviewOutcome::Retired);
    assert_eq!(outcome(&by_cli), KnowledgeReviewOutcome::Updated);
    assert_eq!(outcome(&by_setting), KnowledgeReviewOutcome::Unreviewed);
    assert_eq!(outcome(&by_script), KnowledgeReviewOutcome::Unreviewed);
    assert_eq!(outcome(&unmatched), KnowledgeReviewOutcome::Unreviewed);

    // Unreviewed entries need review since the plan, labelled as such.
    assert_eq!(
        f.entry(&by_path).verified_evidence.as_deref(),
        Some("ran node src/app.js: starts in 1 s")
    );
    let marked = f.entry(&by_setting).needs_review.unwrap();
    assert_eq!(marked.plan_title, "a");
    assert!(f.entry(&by_path).needs_review.is_none());
    let b = f.plan("b", None);
    let block = f.block_for(b);
    assert!(
        block.contains(&format!("- [{by_path}] Start the app")),
        "{block}"
    );
    assert!(
        block.contains(&format!(
            "- [{by_setting}] NEEDS REVIEW (since plan \"a\" landed)"
        )),
        "{block}"
    );
    // Verifying clears it; a closed review no longer asks for evidence.
    f.mark(&by_setting, Some(&orchestrator), None).unwrap();
    assert!(f.entry(&by_setting).needs_review.is_none());
    // Re-opening sends the task again.
    f.daemon
        .execute(Command::KnowledgeReview {
            run_id: f.run_id(a),
            reopen: true,
            done: false,
            obsolete: vec![],
            by: None,
        })
        .unwrap();
    assert!(f.review(a).unwrap().is_open());
    assert_eq!(f.messages(a, "knowledge_review").len(), 2);
}

#[test]
fn a_review_at_final_verification_is_not_repeated_at_landing() {
    let mut f = Fixture::new("final");
    let a = f.plan("a", None);
    f.write(
        KnowledgeSection::Run,
        "Start the app",
        &["src/app.js"],
        KnowledgeAnchors::default(),
    );
    f.commit(a, "src/app.js", "start(2)\n");
    f.done(a, "changed the start");
    f.daemon.knowledge_after_final_verification(&f.run_id(a));
    let review = f.review(a).unwrap();
    assert_eq!(review.trigger, KnowledgeReviewTrigger::FinalVerification);
    assert_eq!(review.items[0].group, KnowledgeReviewGroup::ReVerify);
    assert!(f.messages(a, "knowledge_review")[0]
        .body
        .contains("Re-verify on the plan tip"));
    f.land(a);
    assert_eq!(
        f.review(a).unwrap().id,
        review.id,
        "same plan tip: no second review"
    );
    assert_eq!(f.messages(a, "knowledge_review").len(), 1);
}

fn entry(id: &str, section: KnowledgeSection) -> KnowledgeEntry {
    KnowledgeEntry {
        pinned: false,
        id: KnowledgeId(id.into()),
        workspace_id: "w".into(),
        section,
        title: id.into(),
        body: "b".into(),
        paths: vec![],
        repos: vec![],
        risky: None,
        test_commands: None,
        status: KnowledgeStatus::Active,
        version: 1,
        author: KnowledgeAuthor::user(),
        accepted_by: None,
        source: KnowledgeSource::default(),
        created_at: "1".into(),
        updated_at: "1".into(),
        verified_at: "1".into(),
        stale: None,
        anchors: KnowledgeAnchors::default(),
        origin: None,
        landed_version: None,
        needs_review: None,
        retired_reason: None,
        verified_evidence: None,
        scope: None,
        verified_by: None,
        released: None,
        release_asked: None,
    }
}

#[test]
fn link_matching_reads_declared_links_only() {
    let changes = Changes {
        files: vec![
            "packages/ui/scripts/shots.mjs".into(),
            "local-dev/dev.cjs".into(),
            "packages/journal/src/lib.rs".into(),
        ],
        lines: vec![
            "  sambl plan edit --run <id> [--title <t>]".into(),
            "    pub memory_limit_mb_max: u64,".into(),
            "pnpm --dir packages/ui install".into(),
        ],
    };
    let mut e = entry("kn-1", KnowledgeSection::Setup);
    // The body mentions everything; only declared links count.
    e.body = "local-dev/dev.cjs sambl plan edit memory_limit_mb".into();
    assert!(link_matches(&e, &changes).is_empty());
    e.paths = vec!["local-dev".into(), "local-dev/other.cjs".into()];
    e.anchors = KnowledgeAnchors {
        cli: vec!["sambl plan edit".into(), "sambl plan list".into()],
        settings: vec!["memory_limit_mb".into(), "memory_limit_mb_max".into()],
        commands: vec![
            "node scripts/shots.mjs".into(),
            "pnpm --dir packages/ui install".into(),
            "npm test".into(),
        ],
    };
    e.risky = Some(RiskyPath {
        glob: "packages/journal".into(),
        min_level: TestLevel::Full,
    });
    assert_eq!(
        link_matches(&e, &changes),
        vec![
            "path local-dev",
            "cli sambl plan edit",
            "setting memory_limit_mb_max",
            "command node scripts/shots.mjs",
            "command pnpm --dir packages/ui install",
            "risky packages/journal",
        ]
    );
}

#[test]
fn changed_symbols_list_declarations_fields_and_flags() {
    let lines: Vec<String> = [
        "pub fn land_run(&mut self) {",
        "    pub memory_limit_mb: Option<u64>,",
        "pub enum KnowledgeReviewGroup {",
        "export function reviewCounts(review) {",
        "  sambl workspace knowledge review --run <id> [--reopen | --done]",
        "let x = a--b;",
    ]
    .iter()
    .map(|line| line.to_string())
    .collect();
    assert_eq!(
        changed_symbols(&lines),
        vec![
            "land_run",
            "memory_limit_mb",
            "KnowledgeReviewGroup",
            "reviewCounts",
            "--run",
            "--reopen",
            "--done",
        ]
    );
}

#[test]
fn above_the_scale_limit_the_read_group_keeps_touched_sections() {
    let run = Run {
        id: RunId("run-1".into()),
        title: "p".into(),
        status: RunStatus::Running,
        pipeline: Pipeline::default(),
        kind: RunKind::Plan,
        session: None,
        root: String::new(),
        archived: false,
        settings: PlanSettings::default(),
        paused: false,
        paused_at: None,
        paused_by: None,
        base_branches: vec![],
        branches: vec![],
        workspace_repos: None,
        parent: None,
        waits: vec![],
        notes: String::new(),
        slider_suggestions: Vec::new(),
        forked_from: None,
        ownership: Default::default(),
        last_user_contact: None,
        contact_recorded: false,
        kept: false,
    };
    let mut entries: Vec<KnowledgeEntry> = (0..KNOWLEDGE_REVIEW_READ_ALL_MAX)
        .map(|n| entry(&format!("kn-{n}"), KnowledgeSection::Environment))
        .collect();
    let mut linked = entry("kn-linked", KnowledgeSection::Run);
    linked.paths = vec!["src/app.js".into()];
    entries.push(linked);
    entries.push(entry("kn-run", KnowledgeSection::Run));
    let snapshot = Snapshot {
        runs: vec![run.clone()],
        knowledge: entries,
        ..serde_json::from_str::<Snapshot>(r#"{"cursor":0,"runs":[],"workspaces":[],"stages":[],"agents":[],"panes":[],"attention":[],"artifacts":[],"attempts":[],"messages":[]}"#).unwrap()
    };
    let changes = Changes {
        files: vec!["src/app.js".into()],
        lines: vec![],
    };
    let (items, skipped) = review_items(&snapshot, &run, "w", &changes);
    assert_eq!(skipped, KNOWLEDGE_REVIEW_READ_ALL_MAX);
    let ids: Vec<&str> = items.iter().map(|item| item.entry_id.0.as_str()).collect();
    assert_eq!(ids, vec!["kn-linked", "kn-run"]);
    assert_eq!(items[0].group, KnowledgeReviewGroup::ReVerify);
    assert_eq!(items[1].group, KnowledgeReviewGroup::Read);
    // At or below the limit every entry is read.
    let small = Snapshot {
        knowledge: snapshot.knowledge[KNOWLEDGE_REVIEW_READ_ALL_MAX - 5..].to_vec(),
        ..snapshot.clone()
    };
    let (items, skipped) = review_items(&small, &run, "w", &changes);
    assert_eq!((items.len(), skipped), (7, 0));
}

impl Fixture {
    /// The plan's worker proposes a structured entry (test commands or a
    /// risky path), or retires `target`; the user accepts. Returns the id.
    fn propose_structured(
        &mut self,
        plan: usize,
        target: Option<&str>,
        retire: bool,
        section: KnowledgeSection,
        risky: Option<RiskyPath>,
        test_commands: Option<TestCommands>,
    ) -> String {
        let proposed = self
            .daemon
            .propose_knowledge(Command::KnowledgePropose {
                scope: None,
                run_id: self.run_id(plan),
                agent_id: Some(self.plans[plan].agent.clone()),
                attempt_id: None,
                target: target.map(|id| KnowledgeId(id.into())),
                retire,
                section,
                title: "Structured".into(),
                body: "works on this branch".into(),
                paths: vec![],
                repos: vec![],
                risky,
                test_commands,
                reason: "had to discover it; ran it".into(),
                anchors: KnowledgeAnchors::default(),
            })
            .unwrap();
        self.daemon
            .execute(Command::KnowledgeResolve {
                proposal_id: proposed.proposal_id,
                accept: true,
                by: None,
                edit: None,
                note: None,
            })
            .unwrap();
        match target {
            Some(id) => id.to_string(),
            None => self
                .daemon
                .snapshot()
                .unwrap()
                .knowledge
                .last()
                .unwrap()
                .id
                .0
                .clone(),
        }
    }

    /// A user-written structured entry (no origin).
    fn write_structured(
        &mut self,
        section: KnowledgeSection,
        risky: Option<RiskyPath>,
        test_commands: Option<TestCommands>,
    ) -> String {
        self.daemon
            .execute(Command::KnowledgeWrite {
                scope: None,
                workspace_id: self.workspace_id.clone(),
                entry_id: None,
                section,
                title: "Landed".into(),
                body: "on main".into(),
                paths: vec![],
                repos: vec![],
                risky,
                test_commands,
                retire: false,
                by: None,
                anchors: KnowledgeAnchors::default(),
            })
            .unwrap();
        self.daemon
            .snapshot()
            .unwrap()
            .knowledge
            .last()
            .unwrap()
            .id
            .0
            .clone()
    }

    /// What `plan` uses: its worker's testing brief, the change-only
    /// commands `sambl check` runs, and the risky-path entry ids.
    fn uses(&self, plan: usize) -> (String, Vec<String>, Vec<String>) {
        let run = self.daemon.run_by_id(&self.run_id(plan)).unwrap();
        let attempt = self
            .daemon
            .journal
            .attempt(&self.plans[plan].attempt_id)
            .unwrap()
            .unwrap();
        let stage = self
            .daemon
            .stage_for_run(&run.id, &attempt.stage_id)
            .unwrap();
        let brief = self.daemon.testing_brief(&attempt, &stage, None).unwrap();
        let commands = self
            .daemon
            .test_command_sets(&run, None)
            .unwrap()
            .iter()
            .flat_map(|entry| entry.test_commands.as_ref().unwrap().change_only.clone())
            .collect();
        let risky = self
            .daemon
            .risky_entries(&run)
            .unwrap()
            .into_iter()
            .map(|entry| entry.id.0)
            .collect();
        (brief, commands, risky)
    }
}

fn change_only(command: &str) -> TestCommands {
    TestCommands {
        change_only: vec![command.into()],
        ..TestCommands::default()
    }
}

fn risky_path(glob: &str) -> RiskyPath {
    RiskyPath {
        glob: glob.into(),
        min_level: TestLevel::Full,
    }
}

#[test]
fn unlanded_test_commands_and_risky_paths_stay_in_their_plan() {
    let mut f = Fixture::new("structured");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let commands = f.write_structured(
        KnowledgeSection::TestCommands,
        None,
        Some(change_only("npm test -- landed")),
    );
    let old_risky = f.write_structured(
        KnowledgeSection::RiskyPaths,
        Some(risky_path("src/**")),
        None,
    );
    f.commit(a, "tools/e2e.mjs", "e2e()\n");
    // On plan a's branch: commands replaced, a risky path added, one retired.
    f.propose_structured(
        a,
        Some(&commands),
        false,
        KnowledgeSection::TestCommands,
        None,
        Some(change_only("node tools/e2e.mjs")),
    );
    let new_risky = f.propose_structured(
        a,
        None,
        false,
        KnowledgeSection::RiskyPaths,
        Some(risky_path("scripts/**")),
        None,
    );
    f.propose_structured(
        a,
        Some(&old_risky),
        true,
        KnowledgeSection::RiskyPaths,
        Some(risky_path("src/**")),
        None,
    );
    assert!(f.entry(&new_risky).origin.unwrap().pending());
    assert_eq!(f.entry(&old_risky).status, KnowledgeStatus::Retired);
    let sub = f.plan("sub", Some(&f.run_id(a)));

    // The origin plan and its subplan use the branch's versions.
    for plan in [a, sub] {
        let (brief, commands, risky) = f.uses(plan);
        assert!(brief.contains("node tools/e2e.mjs"), "{brief}");
        assert!(!brief.contains("landed"), "{brief}");
        assert_eq!(commands, vec!["node tools/e2e.mjs".to_string()]);
        assert_eq!(risky, vec![new_risky.clone()]);
    }
    // A sibling keeps what landed: the old commands and the retired path.
    let (brief, commands_b, risky) = f.uses(b);
    assert!(brief.contains("npm test -- landed"), "{brief}");
    assert!(!brief.contains("tools/e2e.mjs"), "{brief}");
    assert_eq!(commands_b, vec!["npm test -- landed".to_string()]);
    assert_eq!(risky, vec![old_risky.clone()]);

    // Once b's base has the origin commit, b uses the new versions.
    f.done(a, "e2e script added");
    let run_a = f.daemon.run_by_id(&f.run_id(a)).unwrap();
    let plan_branch = run_a.branches[0].plan_branch.clone();
    git(&f.repo, &["merge", "-q", "--ff-only", &plan_branch]);
    let (brief, commands_b, risky) = f.uses(b);
    assert!(brief.contains("node tools/e2e.mjs"), "{brief}");
    assert!(!brief.contains("landed"), "{brief}");
    assert_eq!(commands_b, vec!["node tools/e2e.mjs".to_string()]);
    assert_eq!(risky, vec![new_risky]);
}
