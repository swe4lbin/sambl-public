//! Plan-scoped knowledge (`KnowledgeEntry::scope`, docs/subplans-and-workspace-knowledge.md,
//! "Plan-scoped knowledge"): only the plan and its subplans see it, agents
//! scope only to their own plan or the plans above it, it has its own cap,
//! and it expires when the plan lands or is archived (retired, or reviewed
//! in the landing review: promoted or retired). Same temp-repo fixture as
//! `knowledge_sync_tests`; no agent process ever starts.

use crate::knowledge_sync_tests::{command, refusal, Fixture};
use crate::*;

fn scope(run_id: &RunId, on_land: KnowledgeOnLand) -> KnowledgeScope {
    KnowledgeScope {
        run_id: run_id.clone(),
        on_land,
    }
}

impl Fixture {
    /// The worker of `plan` proposes (scope `None` = flag absent).
    fn propose_scoped(
        &mut self,
        plan: usize,
        target: Option<&str>,
        title: &str,
        scope: Option<Option<KnowledgeScope>>,
    ) -> Result<KnowledgeProposalId, DaemonError> {
        self.daemon
            .propose_knowledge(Command::KnowledgePropose {
                run_id: self.run_id(plan),
                agent_id: Some(self.plans[plan].agent.clone()),
                attempt_id: None,
                target: target.map(|id| KnowledgeId(id.into())),
                retire: false,
                section: KnowledgeSection::Test,
                title: title.into(),
                body: format!("{title}: only on this branch"),
                paths: vec![],
                repos: vec![],
                risky: None,
                test_commands: None,
                reason: "had to discover it; ran it".into(),
                anchors: command("node scripts/mock.mjs"),
                scope,
            })
            .map(|proposed| proposed.proposal_id)
    }

    fn resolve(
        &mut self,
        proposal: KnowledgeProposalId,
        by: Option<&AgentId>,
    ) -> Result<Vec<u64>, DaemonError> {
        self.daemon.execute(Command::KnowledgeResolve {
            proposal_id: proposal,
            accept: true,
            by: by.cloned(),
            edit: None,
            note: None,
        })
    }

    /// Proposed by `plan`'s worker and accepted by the user; the entry id.
    fn scoped_entry(&mut self, plan: usize, title: &str, scope: KnowledgeScope) -> String {
        let proposal = self
            .propose_scoped(plan, None, title, Some(Some(scope)))
            .unwrap();
        self.resolve(proposal, None).unwrap();
        self.latest()
    }

    fn latest(&self) -> String {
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

    /// The user's direct write (`scope` as on the wire).
    fn write_scoped(
        &mut self,
        entry: Option<&str>,
        title: &str,
        scope: Option<Option<KnowledgeScope>>,
    ) -> Result<Vec<u64>, DaemonError> {
        self.daemon.execute(Command::KnowledgeWrite {
            workspace_id: self.workspace_id.clone(),
            entry_id: entry.map(|id| KnowledgeId(id.into())),
            section: KnowledgeSection::Other,
            title: title.into(),
            body: format!("{title} body"),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            retire: false,
            by: None,
            anchors: KnowledgeAnchors::default(),
            scope,
        })
    }

    fn archive(&mut self, plan: usize) {
        self.daemon
            .execute(Command::RunSetArchived {
                run_id: self.run_id(plan),
                archived: true,
            })
            .unwrap();
    }
}

#[test]
fn plan_scoped_knowledge_is_seen_by_its_plan_and_subplans_only() {
    let mut f = Fixture::new("scope-visible");
    let parent = f.plan("parent", None);
    let parent_id = f.run_id(parent);
    let child = f.plan("child", Some(&parent_id));
    let child_id = f.run_id(child);
    let sibling = f.plan("sibling", Some(&parent_id));
    let other = f.plan("other", None);

    let mock = f.scoped_entry(
        child,
        "Mock the bookings endpoint",
        scope(&child_id, KnowledgeOnLand::Review),
    );
    // A worker may scope to a plan above its own.
    let family = f.scoped_entry(
        child,
        "Walk the new checkout",
        scope(&parent_id, KnowledgeOnLand::Retire),
    );
    let entry = f.entry(&mock);
    assert_eq!(entry.scope, Some(scope(&child_id, KnowledgeOnLand::Review)));

    let sees = |f: &Fixture, plan: usize, id: &str| f.block_for(plan).contains(&format!("[{id}]"));
    // Its plan (subplans can't nest deeper); not the parent, a sibling or
    // another plan.
    assert!(sees(&f, child, &mock));
    assert!(!sees(&f, parent, &mock));
    assert!(!sees(&f, sibling, &mock));
    assert!(!sees(&f, other, &mock));
    // Scoped to the parent: it and its subplans, still not another plan.
    for plan in [parent, child, sibling] {
        assert!(sees(&f, plan, &family), "plan {plan}");
    }
    assert!(!sees(&f, other, &family));

    // Labelled in the brief.
    let block = f.block_for(child);
    assert!(
        block.contains(&format!(
            "- [{mock}] PLAN {} (only that plan and its subplans see it; reviewed when it lands): Mock the bookings endpoint",
            child_id.0
        )),
        "{block}"
    );
    assert!(block.contains(&format!(
        "- [{family}] PLAN {} (only that plan and its subplans see it; retired when it lands)",
        parent_id.0
    )));

    // The preview and the index agree (plan-scoped entries tag PLAN).
    let preview = f
        .daemon
        .knowledge_preview(&child_id, None, KnowledgeAudience::Worker)
        .unwrap();
    assert!(preview.block.contains(&format!("[{mock}] PLAN")));
    assert!(preview.entries.iter().any(|item| item.id.0 == mock));
    let other_preview = f
        .daemon
        .knowledge_preview(&f.run_id(other), None, KnowledgeAudience::Worker)
        .unwrap();
    assert!(other_preview.entries.iter().all(|item| item.id.0 != mock));

    // Workers scope only to their own plan or the plans above it.
    let refused = refusal(f.propose_scoped(
        child,
        None,
        "Elsewhere",
        Some(Some(scope(&f.run_id(other), KnowledgeOnLand::Review))),
    ));
    assert!(refused.contains("only to their own plan"), "{refused}");
    let refused = refusal(f.propose_scoped(
        child,
        None,
        "Into a sibling",
        Some(Some(scope(&f.run_id(sibling), KnowledgeOnLand::Review))),
    ));
    assert!(refused.contains("only to their own plan"), "{refused}");
    let refused = refusal(f.propose_scoped(
        child,
        None,
        "Nowhere",
        Some(Some(scope(
            &RunId("run-gone".into()),
            KnowledgeOnLand::Review,
        ))),
    ));
    assert!(refused.contains("no such plan"), "{refused}");

    // Another plan's worker can't touch it.
    let refused = refusal(f.propose_scoped(other, Some(&mock), "Taken over", None));
    assert!(refused.contains("belongs to plan"), "{refused}");
    // A workspace-wide entry is never narrowed by a proposal.
    let wide = f
        .write_scoped(None, "Swedish Windows", None)
        .map(|_| f.latest())
        .unwrap();
    let refused = refusal(f.propose_scoped(
        child,
        Some(&wide),
        "Swedish Windows",
        Some(Some(scope(&child_id, KnowledgeOnLand::Review))),
    ));
    assert!(refused.contains("is workspace-wide"), "{refused}");

    // A replacement without --plan keeps the scope.
    let proposal = f
        .propose_scoped(child, Some(&mock), "Mock it v2", None)
        .unwrap();
    f.resolve(proposal, None).unwrap();
    assert_eq!(
        f.entry(&mock).scope,
        Some(scope(&child_id, KnowledgeOnLand::Review))
    );
    assert_eq!(f.entry(&mock).title, "Mock it v2");

    // Widening a parent-scoped entry: the child's orchestrator can't
    // accept it, the parent's can.
    let child_orchestrator = f.orchestrator(child);
    let parent_orchestrator = f.orchestrator(parent);
    let widen = f
        .propose_scoped(child, Some(&family), "Walk the new checkout", Some(None))
        .unwrap();
    let refused = refusal(f.resolve(widen.clone(), Some(&child_orchestrator)));
    assert!(refused.contains("changes the scope of"), "{refused}");
    f.resolve(widen, Some(&parent_orchestrator)).unwrap();
    assert_eq!(f.entry(&family).scope, None);
    assert!(sees(&f, other, &family));
}

#[test]
fn plan_scoped_entries_have_their_own_cap() {
    let mut f = Fixture::new("scope-cap");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let a_id = f.run_id(a);
    for n in 0..KNOWLEDGE_PLAN_ACTIVE_MAX {
        f.write_scoped(
            None,
            &format!("Note {n}"),
            Some(Some(scope(&a_id, KnowledgeOnLand::Retire))),
        )
        .unwrap();
    }
    let refused = refusal(f.write_scoped(
        None,
        "One too many",
        Some(Some(scope(&a_id, KnowledgeOnLand::Retire))),
    ));
    assert!(
        refused.contains(&format!(
            "already has {KNOWLEDGE_PLAN_ACTIVE_MAX} active plan-scoped"
        )),
        "{refused}"
    );
    let refused = refusal(
        f.propose_scoped(
            a,
            None,
            "Proposed too many",
            Some(Some(scope(&a_id, KnowledgeOnLand::Review))),
        )
        .and_then(|proposal| f.resolve(proposal, None)),
    );
    assert!(refused.contains("active plan-scoped"), "{refused}");
    // Another plan, and the workspace, still have room.
    f.write_scoped(
        None,
        "Plan b note",
        Some(Some(scope(&f.run_id(b), KnowledgeOnLand::Retire))),
    )
    .unwrap();
    f.write_scoped(None, "Workspace note", None).unwrap();
    // Widening one of a's moves it to the workspace's count.
    let first = f.daemon.snapshot().unwrap().knowledge[0].id.0.clone();
    f.write_scoped(Some(&first), "Note 0", Some(None)).unwrap();
    assert_eq!(f.entry(&first).scope, None);
    f.write_scoped(
        None,
        "Room again",
        Some(Some(scope(&a_id, KnowledgeOnLand::Retire))),
    )
    .unwrap();
}

#[test]
fn plan_scoped_knowledge_expires_when_its_plan_lands() {
    let mut f = Fixture::new("scope-land");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let a_id = f.run_id(a);
    let orchestrator = f.orchestrator(a);
    f.commit(a, "src/feature.js", "feature()\n");
    let notes = f.scoped_entry(
        a,
        "Feature flags for now",
        scope(&a_id, KnowledgeOnLand::Retire),
    );
    let promote = f.scoped_entry(
        a,
        "Mock the new endpoint",
        scope(&a_id, KnowledgeOnLand::Review),
    );
    let forget = f.scoped_entry(a, "Walk the wizard", scope(&a_id, KnowledgeOnLand::Review));
    // Proposed on a's branch, not scoped: becomes workspace-wide on landing.
    let wide = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Test,
        "Feature check",
        command("node src/feature.js"),
    );
    let theirs = f.scoped_entry(
        b,
        "Plan b only",
        scope(&f.run_id(b), KnowledgeOnLand::Retire),
    );
    std::thread::sleep(std::time::Duration::from_millis(5));
    f.done(a, "feature added");
    f.land(a);

    // on_land retire: retired with the reason, journaled.
    let retired = f.entry(&notes);
    assert_eq!(retired.status, KnowledgeStatus::Retired);
    assert!(
        retired
            .retired_reason
            .as_deref()
            .unwrap()
            .contains("until it landed (on-land retire)"),
        "{:?}",
        retired.retired_reason
    );
    // Another plan's scoped entry is untouched.
    assert_eq!(f.entry(&theirs).status, KnowledgeStatus::Active);

    // on_land review: in the landing review's new group.
    let review = f.review(a).expect("landing opens a review");
    let item = |id: &str| review.items.iter().find(|item| item.entry_id.0 == id);
    assert_eq!(
        item(&promote).unwrap().group,
        KnowledgeReviewGroup::PlanScoped
    );
    assert_eq!(
        item(&forget).unwrap().group,
        KnowledgeReviewGroup::PlanScoped
    );
    assert!(item(&notes).is_none(), "retired entries are not reviewed");
    assert!(
        item(&theirs).is_none(),
        "other plans' scoped entries are not reviewed"
    );
    let proposed_here = item(&wide).unwrap();
    assert!(proposed_here.proposed_here);
    assert_ne!(proposed_here.group, KnowledgeReviewGroup::PlanScoped);
    assert_eq!(
        review.items.last().unwrap().group,
        KnowledgeReviewGroup::PlanScoped,
        "the plan-scoped group comes last"
    );
    let task = &f.messages(a, "knowledge_review")[0];
    assert!(
        task.subject
            .ends_with(", 2 plan-scoped to promote or retire"),
        "{}",
        task.subject
    );
    assert!(
        task.body.contains("Scoped to this plan (--on-land review)"),
        "{}",
        task.body
    );
    assert!(task.body.contains(&format!(
        "- [{wide}] test: Feature check (proposed on this plan's branch)"
    )));
    assert!(task.body.contains("are they still useful to other plans?"));
    assert!(task.body.contains("propose --replace <kn-id> --plan ''"));

    // Promote one: a replacement without scope, accepted by the user.
    let proposal = f
        .daemon
        .propose_knowledge(Command::KnowledgePropose {
            run_id: a_id.clone(),
            agent_id: Some(orchestrator.clone()),
            attempt_id: None,
            target: Some(KnowledgeId(promote.clone())),
            retire: false,
            section: KnowledgeSection::Test,
            title: "Mock the new endpoint".into(),
            body: "now on main".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            reason: "other plans call it now".into(),
            anchors: command("node scripts/mock.mjs"),
            scope: Some(None),
        })
        .unwrap()
        .proposal_id;
    f.resolve(proposal, None).unwrap();
    let (_, shown) = f
        .daemon
        .knowledge_review_command(&a_id, false, false, Vec::new(), None)
        .unwrap();
    let outcome = |shown: &serde_json::Value, id: &str| {
        shown["review"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["entry_id"] == id)
            .map(|item| item["outcome"].as_str().unwrap_or_default().to_string())
            .unwrap()
    };
    assert_eq!(outcome(&shown, &promote), "promoted");
    assert_eq!(outcome(&shown, &forget), "unreviewed");

    // Closing retires the one left unreviewed.
    f.daemon
        .knowledge_review_command(&a_id, false, true, Vec::new(), Some(orchestrator))
        .unwrap();
    let closed = f.review(a).unwrap();
    let closed_item = |id: &str| {
        closed
            .items
            .iter()
            .find(|item| item.entry_id.0 == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        closed_item(&promote).outcome,
        Some(KnowledgeReviewOutcome::Promoted)
    );
    assert_eq!(
        closed_item(&forget).outcome,
        Some(KnowledgeReviewOutcome::Retired)
    );
    assert!(closed_item(&forget)
        .note
        .unwrap()
        .contains("not promoted when the landing review"));
    let forgotten = f.entry(&forget);
    assert_eq!(forgotten.status, KnowledgeStatus::Retired);
    assert!(forgotten.retired_reason.unwrap().contains("not promoted"));
    let promoted = f.entry(&promote);
    assert_eq!(promoted.status, KnowledgeStatus::Active);
    assert_eq!(promoted.scope, None);
    assert!(f.block_for(b).contains(&format!("[{promote}]")));
    assert!(!f.block_for(b).contains(&format!("[{forget}]")));
}

#[test]
fn a_proposed_here_entry_retired_in_review_records_retired() {
    let mut f = Fixture::new("scope-here");
    let a = f.plan("a", None);
    let orchestrator = f.orchestrator(a);
    f.commit(a, "src/feature.js", "feature()\n");
    let wide = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Test,
        "Only for this plan really",
        command("node src/feature.js"),
    );
    std::thread::sleep(std::time::Duration::from_millis(5));
    f.done(a, "feature added");
    f.land(a);
    assert!(f.entry(&wide).origin.unwrap().landed_at.is_some());
    let proposal = f
        .daemon
        .propose_knowledge(Command::KnowledgePropose {
            run_id: f.run_id(a),
            agent_id: Some(orchestrator.clone()),
            attempt_id: None,
            target: Some(KnowledgeId(wide.clone())),
            retire: true,
            section: KnowledgeSection::Test,
            title: String::new(),
            body: String::new(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            reason: "only plan a needed it".into(),
            anchors: KnowledgeAnchors::default(),
            scope: None,
        })
        .unwrap();
    assert!(f.entry(&wide).scope.is_none());
    f.daemon
        .knowledge_review_command(&f.run_id(a), false, true, Vec::new(), Some(orchestrator))
        .unwrap();
    let item = f
        .review(a)
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.entry_id.0 == wide)
        .unwrap();
    assert!(item.proposed_here);
    assert_eq!(item.outcome, Some(KnowledgeReviewOutcome::Retired));
    assert_eq!(item.note.as_deref(), Some("only plan a needed it"));
    let _ = proposal;
}

/// Since 2026-11-21 the Coordinator decides first (knowledge_release_tests);
/// undecided after the wait the entry is retired.
#[test]
fn plan_scoped_knowledge_of_an_archived_plan_is_retired() {
    let mut f = Fixture::new("scope-archive");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let a_id = f.run_id(a);
    let review = f.scoped_entry(a, "Mock it", scope(&a_id, KnowledgeOnLand::Review));
    let theirs = f.scoped_entry(b, "Theirs", scope(&f.run_id(b), KnowledgeOnLand::Review));
    f.archive(a);
    assert!(f.entry(&review).release_asked.is_some());
    let snapshot = f.daemon.journal.snapshot().unwrap();
    let settled = crate::knowledge_sync::origin_sync(&snapshot, "99999999999999");
    f.daemon.apply_origin_sync(settled).unwrap();
    let retired = f.entry(&review);
    assert_eq!(retired.status, KnowledgeStatus::Retired);
    let reason = retired.retired_reason.unwrap();
    assert!(reason.contains("archived before it landed"), "{reason}");
    assert_eq!(f.entry(&theirs).status, KnowledgeStatus::Active);
    // Nothing more to settle.
    assert!(f.daemon.sync_knowledge_origins().unwrap().is_empty());
}

#[test]
fn another_plans_unlanded_or_scoped_test_commands_never_reach_a_brief() {
    // Item 6 of the stage: test-commands entries were read without
    // `versions_for`, so another plan's unlanded entry (booking's kn-79357,
    // pending landing on run-29524) reached every plan's workers.
    let mut f = Fixture::new("scope-testing");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    f.commit(a, "src/feature.js", "feature()\n");
    let proposed = f
        .daemon
        .propose_knowledge(Command::KnowledgePropose {
            run_id: f.run_id(a),
            agent_id: Some(f.plans[a].agent.clone()),
            attempt_id: None,
            target: None,
            retire: false,
            section: KnowledgeSection::TestCommands,
            title: String::new(),
            body: String::new(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: Some(TestCommands {
                change_only: vec!["node src/feature.js --check".into()],
                ..TestCommands::default()
            }),
            reason: "the feature's check".into(),
            anchors: KnowledgeAnchors::default(),
            scope: None,
        })
        .unwrap();
    f.resolve(proposed.proposal_id, None).unwrap();
    let id = f.latest();
    assert!(f.entry(&id).origin.unwrap().pending());
    let brief = |f: &Fixture, plan: usize| {
        let attempt = f
            .daemon
            .journal
            .attempt(&f.plans[plan].attempt_id)
            .unwrap()
            .unwrap();
        let stage = f
            .daemon
            .stage_for_run(&attempt.run_id, &attempt.stage_id)
            .unwrap();
        f.daemon.testing_brief(&attempt, &stage, None).unwrap()
    };
    assert!(brief(&f, a).contains("node src/feature.js --check"));
    let other = brief(&f, b);
    assert!(!other.contains("node src/feature.js --check"), "{other}");

    // A plan-scoped test-commands entry: the same.
    f.daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: f.workspace_id.clone(),
            entry_id: None,
            section: KnowledgeSection::TestCommands,
            title: String::new(),
            body: String::new(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: Some(TestCommands {
                change_only: vec!["npm run plan-b-only".into()],
                ..TestCommands::default()
            }),
            retire: false,
            by: None,
            anchors: KnowledgeAnchors::default(),
            scope: Some(Some(scope(&f.run_id(b), KnowledgeOnLand::Retire))),
        })
        .unwrap();
    assert!(brief(&f, b).contains("npm run plan-b-only"));
    assert!(!brief(&f, a).contains("npm run plan-b-only"));
}

#[test]
fn checks_and_risky_paths_see_plan_scoped_entries_of_their_family_only() {
    // The final checks and the risky-path check read knowledge without a
    // snapshot (`knowledge_seen_by`), which loads the plans only when an
    // entry needs them: a scoped entry does, else a subplan never finds
    // its parent and loses the entries scoped to it.
    let mut f = Fixture::new("scope-seen-by");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let b_id = f.run_id(b);
    let c = f.plan("c", Some(&b_id));
    let write = |f: &mut Fixture, section, risky, test_commands| {
        f.daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: f.workspace_id.clone(),
                entry_id: None,
                section,
                title: String::new(),
                body: "plan b only".into(),
                paths: vec![],
                repos: vec![],
                risky,
                test_commands,
                retire: false,
                by: None,
                anchors: KnowledgeAnchors::default(),
                scope: Some(Some(scope(&b_id, KnowledgeOnLand::Retire))),
            })
            .unwrap();
    };
    write(
        &mut f,
        KnowledgeSection::TestCommands,
        None,
        Some(TestCommands {
            change_only: vec!["npm run plan-b-only".into()],
            ..TestCommands::default()
        }),
    );
    write(
        &mut f,
        KnowledgeSection::RiskyPaths,
        Some(RiskyPath {
            glob: "src/b/**".into(),
            min_level: TestLevel::Full,
        }),
        None,
    );
    let seen = |f: &Fixture, plan: usize| {
        let run = f.daemon.run_by_id(&f.run_id(plan)).unwrap();
        let commands = f.daemon.test_command_sets(&run, None).unwrap().len();
        let risky = f.daemon.risky_entries(&run).unwrap().len();
        (commands, risky)
    };
    assert_eq!(seen(&f, b), (1, 1));
    assert_eq!(seen(&f, c), (1, 1), "a subplan sees its parent's scope");
    assert_eq!(seen(&f, a), (0, 0));
}
