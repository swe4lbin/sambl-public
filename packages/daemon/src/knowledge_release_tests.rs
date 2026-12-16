//! Knowledge from a role pane (ADR-008) and releasing a closed plan's
//! knowledge (`knowledge_release`): role attribution of proposals, reviews,
//! verifications and accepts; `show` of proposals; release by the
//! Coordinator and by the origin plan's orchestrator, refused for an open
//! plan and for workers; a plan closing unlanded hands its knowledge to the
//! Coordinator, and undecided it expires. Same temp-repo fixture as
//! `knowledge_sync_tests`; the role agent is journaled, never started.

use crate::knowledge_sync_tests::{command, refusal, Fixture};
use crate::role_panes::{role_pane_id, role_run_id};
use crate::*;

/// Far enough after any real "now" for an undecided release to expire.
const LATER: &str = "99999999999999";

impl Fixture {
    /// The Coordinator's agent in its role pane, journaled, never started.
    fn coordinator(&mut self) -> AgentId {
        let workspace = self.workspace_id.clone();
        self.daemon.ensure_coordinator(&workspace).unwrap();
        let run_id = role_run_id(&workspace, COORDINATOR_ROLE);
        let pane_id = role_pane_id(&workspace, COORDINATOR_ROLE);
        let agent = AgentId("agent-coordinator".into());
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
                    title: "Coordinator".into(),
                    restart: None,
                    account_move: None,
                },
            })
            .unwrap();
        agent
    }

    fn role_run(&self) -> RunId {
        role_run_id(&self.workspace_id, COORDINATOR_ROLE)
    }

    /// A proposal from `run_id` (a plan, or a role pane's run ID) by
    /// `agent`, scoped as given.
    fn propose_from(
        &mut self,
        run_id: RunId,
        agent: &AgentId,
        title: &str,
        scope: Option<Option<KnowledgeScope>>,
    ) -> Result<KnowledgeProposal, DaemonError> {
        let proposed = self.daemon.propose_knowledge(Command::KnowledgePropose {
            run_id,
            agent_id: Some(agent.clone()),
            attempt_id: None,
            target: None,
            retire: false,
            section: KnowledgeSection::Other,
            title: title.into(),
            body: format!("{title}: how it is done"),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            reason: "found it out; checked it".into(),
            anchors: KnowledgeAnchors::default(),
            scope,
        })?;
        Ok(self
            .daemon
            .journal
            .knowledge_proposals(false)
            .unwrap()
            .into_iter()
            .find(|proposal| proposal.id == proposed.proposal_id)
            .unwrap())
    }

    fn release(
        &mut self,
        ids: &[&str],
        retire: bool,
        by: Option<&AgentId>,
    ) -> Result<Vec<String>, DaemonError> {
        self.daemon
            .release_knowledge(
                ids.iter().map(|id| KnowledgeId(id.to_string())).collect(),
                "other plans need it".into(),
                retire,
                by.cloned(),
            )
            .map(|(_, lines)| lines)
    }

    /// Whether `plan` sees entry `id` (any version of it).
    fn sees(&self, plan: usize, id: &str) -> bool {
        let snapshot = self.daemon.snapshot().unwrap();
        let run = family::find_run(&snapshot.runs, &self.run_id(plan))
            .unwrap()
            .clone();
        self.daemon
            .knowledge_seen_by(&run, &snapshot.knowledge)
            .unwrap()
            .iter()
            .any(|entry| entry.id.0 == id)
    }

    /// Every stage of `plan` done (its worker's stage only, here).
    fn all_done(&mut self, plan: usize) {
        let stage = StageId(format!(
            "stage-{}",
            self.plans[plan].attempt_id.trim_start_matches("attempt-")
        ));
        self.daemon
            .journal
            .append(&Event::StageUpdated {
                run_id: self.run_id(plan),
                stage_id: stage,
                status: StageStatus::Done,
                progress: 1.0,
                done_items: 1,
                total_items: 1,
            })
            .unwrap();
    }

    fn coordinator_messages(&self) -> Vec<OrchestrationMessage> {
        self.daemon
            .journal
            .messages()
            .unwrap()
            .into_iter()
            .filter(|message| {
                message.to == COORDINATOR_ROLE
                    && message.message_type == crate::knowledge_orphaned::KNOWLEDGE_ORPHANED
            })
            .collect()
    }
}

/// Item 1 and 3: from a role pane without a plan, a proposal, a verify,
/// an accept and a review close are the role's (`role:coordinator`); a
/// role never accepts its own proposal.
#[test]
fn knowledge_from_a_role_pane_is_attributed_to_the_role() {
    let mut f = Fixture::new("role-pane");
    let a = f.plan("a", None);
    let coordinator = f.coordinator();
    let role_run = f.role_run();

    // Propose without --run: workspace-wide, the role's, no plan source.
    let own = f
        .propose_from(role_run.clone(), &coordinator, "Coordinator fact", None)
        .unwrap();
    assert_eq!(own.author.role, KnowledgeRole::Role);
    assert_eq!(own.author.role_id.as_deref(), Some("role:coordinator"));
    assert_eq!(own.workspace_id, f.workspace_id);
    assert_eq!(own.source.run_id, None);
    assert!(own.scope.is_none() && own.origin.is_none());
    assert_eq!(own.author.label(), "role:coordinator");
    // With --run <plan> it comes from that plan; --plan scopes it.
    let from_plan = f
        .propose_from(
            f.run_id(a),
            &coordinator,
            "Plan a fact",
            Some(Some(KnowledgeScope {
                run_id: f.run_id(a),
                on_land: KnowledgeOnLand::Review,
            })),
        )
        .unwrap();
    assert_eq!(from_plan.source.run_id, Some(f.run_id(a)));
    assert_eq!(from_plan.author.role, KnowledgeRole::Role);
    assert_eq!(from_plan.scope.unwrap().run_id, f.run_id(a));

    // Its own proposal needs the user; a worker's it accepts.
    let why = refusal(f.daemon.execute(Command::KnowledgeResolve {
        proposal_id: own.id.clone(),
        accept: true,
        by: Some(coordinator.clone()),
        edit: None,
        note: None,
    }));
    assert!(why.contains("your own proposal"), "{why}");
    let worker = f.plans[a].agent.clone();
    let theirs = f
        .propose_from(f.run_id(a), &worker, "Worker fact", None)
        .unwrap();
    f.daemon
        .execute(Command::KnowledgeResolve {
            proposal_id: theirs.id.clone(),
            accept: true,
            by: Some(coordinator.clone()),
            edit: None,
            note: None,
        })
        .unwrap();
    let accepted = f.daemon.snapshot().unwrap().knowledge.pop().unwrap();
    assert_eq!(
        accepted
            .accepted_by
            .as_ref()
            .map(KnowledgeAuthor::label)
            .as_deref(),
        Some("role:coordinator")
    );

    // Verify from the role pane: recorded as the role's.
    f.mark(&accepted.id.0, Some(&coordinator), None).unwrap();
    let verified = f.entry(&accepted.id.0);
    assert_eq!(
        verified
            .verified_by
            .as_ref()
            .map(KnowledgeAuthor::label)
            .as_deref(),
        Some("role:coordinator")
    );

    // Show resolves proposals as well as entries, resolved ones too.
    let shown = f
        .daemon
        .knowledge_show(&[
            own.id.0.clone(),
            theirs.id.0.clone(),
            accepted.id.0.clone(),
            "kp-nope".into(),
        ])
        .unwrap();
    assert_eq!(shown["proposals"].as_array().unwrap().len(), 2);
    assert_eq!(shown["proposals"][1]["status"], "accepted");
    assert_eq!(shown["entries"][0]["id"], accepted.id.0.as_str());
    assert_eq!(shown["missing"][0], "kp-nope");

    // A review: shown and closed from the role pane without --run.
    let why = refusal(f.daemon.knowledge_review_command(
        &role_run,
        false,
        true,
        vec![],
        Some(coordinator.clone()),
    ));
    assert!(why.contains("no knowledge review is open"), "{why}");
    f.commit(a, "src/app.js", "start(2)\n");
    f.done(a, "changed the app");
    f.land(a);
    assert!(f.review(a).unwrap().is_open());
    let (_, shown) = f
        .daemon
        .knowledge_review_command(&role_run, false, false, vec![], Some(coordinator.clone()))
        .unwrap();
    assert_eq!(shown["review"]["run_id"], f.run_id(a).0.as_str());
    let (_, closed) = f
        .daemon
        .knowledge_review_command(&role_run, false, true, vec![], Some(coordinator.clone()))
        .unwrap();
    let review = f.review(a).unwrap();
    assert_eq!(
        review
            .closed_by
            .as_ref()
            .map(KnowledgeAuthor::label)
            .as_deref(),
        Some("role:coordinator")
    );
    let task = closed["task"].as_str().unwrap();
    assert!(task.contains("by role:coordinator."), "{task}");
    assert!(!task.contains("an agent"), "{task}");
}

/// Item 4: a done but unlanded plan's pending-landing entry (booking's
/// kn-311943) is released by the Coordinator or by that plan's
/// orchestrator and other plans see it; an open plan's is refused, and so
/// are workers and another plan's orchestrator.
#[test]
fn a_closed_plans_knowledge_is_released_by_the_coordinator_or_its_orchestrator() {
    let mut f = Fixture::new("release");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    f.commit(a, "src/feature.js", "feature()\n");
    let first = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Test,
        "Feature check",
        command("node src/feature.js"),
    );
    let second = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Test,
        "Feature shots",
        command("node scripts/shots.mjs"),
    );
    assert!(f.entry(&first).origin.unwrap().pending());
    assert!(!f.sees(b, &first));
    let coordinator = f.coordinator();
    let worker = f.plans[b].agent.clone();
    let orchestrator_a = f.orchestrator(a);
    let orchestrator_b = f.orchestrator(b);

    // Plan a is open: refused, naming its state.
    let why = refusal(f.release(&[&first], false, Some(&coordinator)));
    assert!(why.contains("is open: 0/1 stages done"), "{why}");
    assert!(why.contains("once the plan is closed"), "{why}");
    let why = refusal(f.release(&[&first], false, None));
    assert!(why.contains("is open"), "{why}");

    // Done, never landed: closed.
    f.all_done(a);
    let why = refusal(f.release(&[&first], false, Some(&worker)));
    assert!(
        why.contains("only the user, a role of the workspace"),
        "{why}"
    );
    let why = refusal(f.release(&[&first], false, Some(&orchestrator_b)));
    assert!(why.contains("its orchestrator"), "{why}");
    let lines = f.release(&[&first], false, Some(&coordinator)).unwrap();
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].contains("released workspace-wide (was pending landing on plan"),
        "{}",
        lines[0]
    );
    let released = f.entry(&first);
    assert!(released.origin.is_none() && released.scope.is_none());
    let record = released.released.clone().unwrap();
    assert_eq!(record.by.label(), "role:coordinator");
    assert_eq!(record.run_id, f.run_id(a));
    assert_eq!(record.reason, "other plans need it");
    assert!(f.sees(b, &first));
    // The origin plan's orchestrator releases the other one.
    f.release(&[&second], false, Some(&orchestrator_a)).unwrap();
    assert!(f.sees(b, &second));
    assert_eq!(
        f.entry(&second).released.unwrap().by.label(),
        format!("orchestrator {}", orchestrator_a.0)
    );
    // Nothing left to release; the sync leaves them alone.
    let why = refusal(f.release(&[&first], false, None));
    assert!(why.contains("workspace-wide already"), "{why}");
    f.daemon.sync_knowledge_origins().unwrap();
    assert_eq!(f.entry(&first).status, KnowledgeStatus::Active);
    assert!(f.sees(b, &first));
}

/// Item 4b: archiving an unlanded plan hands its scoped entry to the
/// Coordinator (one message listing it) instead of retiring it; it stays
/// hidden from other plans. Undecided after the wait it is retired, and a
/// release still brings it back.
#[test]
fn a_plan_closing_unlanded_hands_its_knowledge_to_the_coordinator() {
    let mut f = Fixture::new("handoff");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let a_id = f.run_id(a);
    let worker = f.plans[a].agent.clone();
    let proposal = f
        .propose_from(
            a_id.clone(),
            &worker,
            "Mock the endpoint",
            Some(Some(KnowledgeScope {
                run_id: a_id.clone(),
                on_land: KnowledgeOnLand::Review,
            })),
        )
        .unwrap();
    f.daemon
        .execute(Command::KnowledgeResolve {
            proposal_id: proposal.id,
            accept: true,
            by: None,
            edit: None,
            note: None,
        })
        .unwrap();
    let scoped = f.daemon.snapshot().unwrap().knowledge.pop().unwrap().id.0;
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: a_id.clone(),
            archived: true,
        })
        .unwrap();
    let asked = f.entry(&scoped);
    assert_eq!(asked.status, KnowledgeStatus::Active, "not retired at once");
    let mark = asked
        .release_asked
        .clone()
        .expect("the Coordinator is asked");
    assert_eq!(mark.run_id, a_id);
    assert!(
        mark.reason.contains("archived before it landed"),
        "{}",
        mark.reason
    );
    assert!(!f.sees(b, &scoped), "hidden from other plans until decided");
    // The digest waits a few minutes for more plans to close.
    let later = f.daemon.now() + crate::knowledge_orphaned::ORPHANED_DIGEST_WAIT_MS + 1_000;
    f.daemon.pump_orphaned_knowledge(later).unwrap();
    let messages = f.coordinator_messages();
    assert_eq!(messages.len(), 1, "one message for the plan");
    assert!(
        messages[0].body.contains(&format!(
            "- [{scoped}] other · Mock the endpoint (scoped to the plan)"
        )),
        "{}",
        messages[0].body
    );
    assert!(messages[0]
        .body
        .contains("sambl workspace knowledge release <kn-id>... --reason"));
    assert!(messages[0].body.contains("--retire"));
    // The next syncs neither ask again nor retire it.
    f.daemon.sync_knowledge_origins().unwrap();
    assert_eq!(f.coordinator_messages().len(), 1);
    assert_eq!(f.entry(&scoped).status, KnowledgeStatus::Active);

    // Undecided after the wait: retired as the close retired it, marked.
    let snapshot = f.daemon.journal.snapshot().unwrap();
    let settled = crate::knowledge_sync::origin_sync(&snapshot, LATER);
    f.daemon.apply_origin_sync(settled).unwrap();
    let expired = f.entry(&scoped);
    assert_eq!(expired.status, KnowledgeStatus::Retired);
    let reason = expired.retired_reason.clone().unwrap();
    assert!(
        reason.contains("no release decision within 7 days"),
        "{reason}"
    );
    assert!(expired.release_asked.is_some());
    // A release still brings it back, workspace-wide.
    let coordinator = f.coordinator();
    f.release(&[&scoped], false, Some(&coordinator)).unwrap();
    let back = f.entry(&scoped);
    assert_eq!(back.status, KnowledgeStatus::Active);
    assert!(back.scope.is_none() && back.release_asked.is_none());
    assert!(f.sees(b, &scoped));
}

/// The Coordinator's other answer: retire at once.
#[test]
fn the_coordinator_retires_a_closed_plans_entry() {
    let mut f = Fixture::new("release-retire");
    let a = f.plan("a", None);
    let b = f.plan("b", None);
    let kept = f.write(KnowledgeSection::Setup, "Install", &[], command("npm ci"));
    f.commit(a, "src/new.js", "x\n");
    f.propose_and_accept(
        a,
        Some(&kept),
        KnowledgeSection::Setup,
        "Install twice",
        command("npm ci && npm ci"),
    );
    let coordinator = f.coordinator();
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: f.run_id(a),
            archived: true,
        })
        .unwrap();
    assert!(f.entry(&kept).release_asked.is_some());
    let lines = f.release(&[&kept], true, Some(&coordinator)).unwrap();
    assert!(lines[0].contains("retired"), "{}", lines[0]);
    // A replacement gives way to the version it replaced.
    let restored = f.entry(&kept);
    assert_eq!(restored.status, KnowledgeStatus::Active);
    assert_eq!(restored.title, "Install");
    assert!(restored.origin.is_none() && restored.release_asked.is_none());
    assert!(f.sees(b, &kept));
}
