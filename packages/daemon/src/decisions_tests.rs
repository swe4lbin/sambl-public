//! Decision capture (`decisions`): the user's and a device's brief answers
//! are recorded and sent to the Coordinator, other answers are not, the
//! Coordinator's own brief and record stay with it, `DecisionRecord`
//! dedupes by source and by text and adds to a brief answer, refuses a
//! secret, takes a worker's record, and the records replay from the
//! journal. No agent is started: nothing pumps the wakes.

use crate::decisions::{brief_answer_text, NewDecision, Recorded};
use crate::role_panes::{role_context_prompt, role_pane_id, role_run_id};
use crate::*;
use sambl_natives::scratch::TempGuard;

struct Fixture {
    daemon: Daemon,
    plan: RunId,
    workspace: String,
    journal: std::path::PathBuf,
    briefs: u32,
    /// Removed last, after the daemon closed its journal.
    _dir: TempGuard,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = TempGuard::unique(&format!("decisions-{tag}"));
        let root = dir.join("ws");
        std::fs::create_dir_all(&root).unwrap();
        let journal = dir.join("journal.db");
        let mut daemon = Daemon::open(&journal).unwrap();
        daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "Booking".into(),
                root: root.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run = daemon.snapshot().unwrap().runs.last().unwrap().clone();
        let workspace = workspace_key(&run.root, &run.id);
        Self {
            daemon,
            plan: run.id,
            workspace,
            journal,
            briefs: 0,
            _dir: dir,
        }
    }

    /// An open brief "Pick a cache" (A or B, B recommended) in `run`.
    fn brief_in(&mut self, run: &RunId, from: &str, kind: Option<&str>) -> Brief {
        self.briefs += 1;
        let brief = Brief {
            id: format!("brief-t{}", self.briefs),
            run_id: Some(run.clone()),
            from: from.into(),
            to: BriefTarget::User,
            urgency: BriefUrgency::Soon,
            title: "Pick a cache".into(),
            blocks: vec![BriefBlock::Choice {
                options: ["A", "B"]
                    .map(|id| BriefOption {
                        id: id.into(),
                        label: format!("Option {id}"),
                        description: None,
                    })
                    .to_vec(),
                recommended: Some("B".into()),
            }],
            answer_spec: BriefAnswerKind::Choice,
            status: BriefStatus::Open,
            kind: kind.map(str::to_string),
            created_at: "1".into(),
            updated_at: "1".into(),
            ..Default::default()
        };
        self.daemon
            .journal
            .append(&Event::BriefCreated {
                brief: Box::new(brief.clone()),
            })
            .unwrap();
        brief
    }

    fn brief(&mut self) -> Brief {
        let plan = self.plan.clone();
        self.brief_in(&plan, "agent-worker", None)
    }

    fn answer(
        &mut self,
        brief: &Brief,
        choice: &str,
        text: Option<&str>,
        by: Option<BriefResponder>,
        by_id: Option<&str>,
    ) {
        self.daemon
            .execute(Command::BriefAnswer {
                brief_id: brief.id.clone(),
                answer: BriefAnswer {
                    choice: Some(choice.into()),
                    text: text.map(str::to_string),
                    ..Default::default()
                },
                by,
                by_id: by_id.map(str::to_string),
            })
            .unwrap();
    }

    fn decisions(&self) -> Vec<RecordedDecision> {
        self.daemon.journal.decisions().unwrap()
    }

    /// `user_decision` messages to the Coordinator.
    fn sent(&self) -> Vec<OrchestrationMessage> {
        self.daemon
            .journal
            .messages()
            .unwrap()
            .into_iter()
            .filter(|message| message.message_type == USER_DECISION_MESSAGE)
            .inspect(|message| {
                assert_eq!(message.to, COORDINATOR_ROLE);
                assert_eq!(message.from, "daemon");
                assert!(!role_panes::urgent(message), "not urgent");
            })
            .collect()
    }

    fn record(
        &mut self,
        kind: DecisionKind,
        text: &str,
        source: Option<&str>,
        by: Option<&str>,
    ) -> Result<Recorded, DaemonError> {
        self.daemon.record_decision(NewDecision {
            kind,
            text: text.into(),
            quote: None,
            source: source.map(str::to_string),
            run_id: Some(self.plan.clone()),
            workspace_id: None,
            by: by.map(str::to_string),
        })
    }

    /// The Coordinator's agent in its role pane, journaled, never started.
    fn coordinator_agent(&mut self) -> AgentId {
        let workspace = self.workspace.clone();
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
}

fn new_id(recorded: Recorded) -> RecordedDecision {
    match recorded {
        Recorded::New { decision, .. } => decision,
        Recorded::Already(decision) => panic!("already recorded as {}", decision.id),
    }
}

fn already(recorded: Recorded) -> String {
    match recorded {
        Recorded::Already(decision) => decision.id,
        Recorded::New { decision, .. } => panic!("recorded anew as {}", decision.id),
    }
}

#[test]
fn a_user_brief_answer_reaches_the_coordinator_once() {
    let mut f = Fixture::new("user");
    let brief = f.brief();
    f.answer(&brief, "A", Some("and keep the old API"), None, None);
    let decisions = f.decisions();
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    let decision = &decisions[0];
    assert!(decision.id.starts_with("dec-"));
    assert_eq!(decision.workspace_id, f.workspace);
    assert_eq!(decision.run_id.as_ref(), Some(&f.plan));
    assert_eq!(decision.kind, DecisionKind::Decision);
    assert_eq!(decision.origin, DecisionOrigin::BriefAnswer);
    assert_eq!(decision.by, "user");
    assert_eq!(decision.source.as_deref(), Some(brief.id.as_str()));
    assert_eq!(
        decision.text,
        "Pick a cache: Option A (not the recommendation); \"and keep the old API\""
    );
    let sent = f.sent();
    assert_eq!(sent.len(), 1, "once");
    let message = &sent[0];
    assert_eq!(decision.message_id.as_deref(), Some(message.id.as_str()));
    assert_eq!(message.run_id, f.plan);
    assert_eq!(
        message.subject,
        format!(
            "User decision (plan \"Booking\" ({})): Pick a cache: Option A (not the recommendation); \"and keep the old API\"",
            f.plan.0
        )
    );
    assert!(
        message.body.contains(&format!("Source: {}", brief.id)),
        "{}",
        message.body
    );
    assert!(message
        .body
        .contains("Recorded by user (Sambl, from the user's brief answer)"));
    assert!(message
        .body
        .contains("Save it under Rules and promises or Decisions"));
    // The Coordinator exists and has it queued.
    assert!(f
        .daemon
        .journal
        .role(&f.workspace, COORDINATOR_ROLE)
        .unwrap()
        .is_some());
}

#[test]
fn a_device_answer_records_the_device() {
    let mut f = Fixture::new("device");
    let brief = f.brief();
    f.answer(
        &brief,
        "B",
        None,
        Some(BriefResponder::Device),
        Some("device-7"),
    );
    let decisions = f.decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].by, "device-7");
    assert_eq!(
        decisions[0].text,
        "Pick a cache: Option B (the recommendation)"
    );
    assert_eq!(f.sent().len(), 1);
}

#[test]
fn answers_that_are_no_user_decision_are_not_recorded() {
    let mut f = Fixture::new("skip");
    // Another agent and the orchestrator answer: never the user's decision.
    let brief = f.brief();
    f.answer(
        &brief,
        "A",
        Some("the user said so"),
        None,
        Some("agent-other"),
    );
    let brief = f.brief();
    f.answer(
        &brief,
        "A",
        None,
        Some(BriefResponder::Orchestrator),
        Some("agent-orch"),
    );
    // The user answers briefs whose answers are no decision.
    let plan = f.plan.clone();
    let answer = BriefAnswer {
        choice: Some("A".into()),
        text: Some("hunter2hunter2".into()),
        ..Default::default()
    };
    for (from, kind) in [
        ("agent-worker", Some(BRIEF_KIND_PERMISSION)),
        ("agent-worker", Some(BRIEF_KIND_CREDENTIALS)),
        ("agent-worker", Some(BRIEF_KIND_LOGIN)),
        (BRIEF_FROM_DAEMON, Some(ATTENTION_LOW_DISK)),
        (BRIEF_FROM_DAEMON, Some(BRIEF_KIND_LAND)),
        (BRIEF_FROM_DAEMON, Some(BRIEF_KIND_RELEASE)),
        ("agent-coordinator", Some(BRIEF_KIND_RELEASE)),
        ("agent-coordinator", Some(BRIEF_KIND_RELEASE_FAILED)),
    ] {
        let brief = f.brief_in(&plan, from, kind);
        for by in [BriefResponder::User, BriefResponder::Device] {
            let seqs = f
                .daemon
                .record_brief_decision(&brief, &answer, by, Some("device-1"))
                .unwrap();
            assert!(seqs.is_empty(), "{from} {kind:?} recorded");
        }
    }
    // A timeout or a dismissed default is nobody's decision either.
    let brief = f.brief();
    for by in [BriefResponder::Timeout, BriefResponder::DismissedDefault] {
        assert!(f
            .daemon
            .record_brief_decision(&brief, &answer, by, None)
            .unwrap()
            .is_empty());
    }
    assert!(f.decisions().is_empty(), "{:?}", f.decisions());
    assert!(f.sent().is_empty());
}

#[test]
fn the_coordinators_own_brief_is_journaled_not_sent() {
    let mut f = Fixture::new("own-brief");
    let agent = f.coordinator_agent();
    let role_run = role_run_id(&f.workspace, COORDINATOR_ROLE);
    let brief = f.brief_in(&role_run, &agent.0, None);
    f.answer(&brief, "B", None, None, None);
    let decisions = f.decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].workspace_id, f.workspace);
    assert!(decisions[0].message_id.is_none());
    assert!(f.sent().is_empty());
}

#[test]
fn a_record_dedupes_by_source_and_text_and_adds_to_a_brief_answer() {
    let mut f = Fixture::new("dedupe");
    let brief = f.brief();
    f.answer(&brief, "A", None, None, None);
    let answered = f.decisions()[0].id.clone();

    // The agent's reading of that answer: an addendum.
    let addendum = new_id(
        f.record(
            DecisionKind::Rule,
            "Caches never hold personal data",
            Some(&brief.id),
            Some("agent-orch"),
        )
        .unwrap(),
    );
    assert_eq!(addendum.adds_to.as_deref(), Some(answered.as_str()));
    assert_eq!(addendum.origin, DecisionOrigin::Agent);
    let sent = f.sent();
    assert_eq!(sent.len(), 2);
    assert!(
        sent[1]
            .subject
            .starts_with(&format!("User rule, adds to {answered} (plan")),
        "{}",
        sent[1].subject
    );
    assert!(sent[1].body.contains(&format!("It adds to {answered}")));
    // The same source and kind again: already recorded.
    let again = f
        .record(
            DecisionKind::Rule,
            "Other words",
            Some(&brief.id),
            Some("agent-2"),
        )
        .unwrap();
    assert_eq!(already(again), addendum.id);

    // No source: the same kind and normalized text is the key.
    let fixes = new_id(
        f.record(DecisionKind::Priority, "Fixes before features.", None, None)
            .unwrap(),
    );
    assert_eq!(fixes.origin, DecisionOrigin::User);
    assert_eq!(fixes.by, "user");
    let again = f
        .record(
            DecisionKind::Priority,
            "  fixes BEFORE features ",
            None,
            Some("agent-9"),
        )
        .unwrap();
    assert_eq!(already(again), fixes.id);
    // Another kind is another record.
    new_id(
        f.record(DecisionKind::Promise, "Fixes before features", None, None)
            .unwrap(),
    );

    // A message source: by source and kind.
    let message = OrchestrationMessage {
        id: "message-t1".into(),
        run_id: f.plan.clone(),
        from: "user".into(),
        to: "orchestrator".into(),
        message_type: "message".into(),
        subject: "deploys".into(),
        body: "no deploys on fridays".into(),
        stage_id: None,
        attempt_id: None,
        created_at: "1".into(),
        attention_id: None,
        queued_for: None,
        delivered_at: None,
        undeliverable: None,
        route: None,
    };
    f.daemon
        .journal
        .append(&Event::MessageCreated { message })
        .unwrap();
    let rule = new_id(
        f.record(
            DecisionKind::Rule,
            "No deploys on Fridays",
            Some("message-t1"),
            Some("agent-orch"),
        )
        .unwrap(),
    );
    assert!(rule.adds_to.is_none());
    let again = f
        .record(
            DecisionKind::Rule,
            "Never deploy Friday",
            Some("message-t1"),
            Some("agent-orch"),
        )
        .unwrap();
    assert_eq!(already(again), rule.id);

    // Unknown or odd sources are refused.
    for source in ["brief-missing", "message-missing", "kn-1"] {
        assert!(f
            .record(DecisionKind::Rule, "x", Some(source), None)
            .is_err());
    }
    // Every record sent once: the brief answer, the addendum, three new ones.
    assert_eq!(f.sent().len(), 5);
    assert_eq!(f.decisions().len(), 5);
}

#[test]
fn a_secret_is_refused() {
    let mut f = Fixture::new("secret");
    let text = f
        .record(
            DecisionKind::Rule,
            "Deploy with ghp_abcdefghijklmnopqrstuvwxyz0123",
            None,
            None,
        )
        .err()
        .unwrap()
        .to_string();
    assert!(
        text.contains("looks like it contains a secret (API token)"),
        "{text}"
    );
    let plan = f.plan.clone();
    let quote = f
        .daemon
        .record_decision(NewDecision {
            kind: DecisionKind::Promise,
            text: "Ship the key rotation".into(),
            quote: Some("use AKIAABCDEFGHIJKLMNOP for now".into()),
            source: None,
            run_id: Some(plan),
            workspace_id: None,
            by: None,
        })
        .err()
        .unwrap()
        .to_string();
    assert!(quote.contains("AWS access key"), "{quote}");
    // A secret in a brief's free text is left out of the record.
    let brief = f.brief();
    f.answer(
        &brief,
        "A",
        Some("use ghp_abcdefghijklmnopqrstuvwxyz0123"),
        None,
        None,
    );
    let decisions = f.decisions();
    assert_eq!(decisions.len(), 1);
    assert!(!decisions[0].text.contains("ghp_"), "{}", decisions[0].text);
    assert!(decisions[0].text.contains("free text left out"));
}

#[test]
fn a_worker_records_and_the_coordinator_does_not_hear_itself() {
    let mut f = Fixture::new("worker");
    // A worker of the plan (its agent unknown here: the run names the plan).
    let worker = new_id(
        f.record(
            DecisionKind::Promise,
            "Customer gets the export by Friday",
            None,
            Some("agent-worker-1"),
        )
        .unwrap(),
    );
    assert_eq!(worker.by, "agent-worker-1");
    assert!(worker.message_id.is_some());
    // By workspace, with no plan.
    let workspace = f.workspace.clone();
    let user = f
        .daemon
        .record_decision(NewDecision {
            kind: DecisionKind::Rule,
            text: "Ask before any migration".into(),
            quote: None,
            source: None,
            run_id: None,
            workspace_id: Some(workspace.clone()),
            by: None,
        })
        .unwrap();
    let user = new_id(user);
    assert!(user.run_id.is_none());
    let message = f
        .daemon
        .journal
        .message(user.message_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(message.run_id, role_run_id(&workspace, COORDINATOR_ROLE));
    assert!(message.subject.starts_with("User rule (no plan): "));
    // Neither a run nor a workspace: refused.
    assert!(f
        .daemon
        .record_decision(NewDecision {
            kind: DecisionKind::Rule,
            text: "x".into(),
            quote: None,
            source: None,
            run_id: None,
            workspace_id: None,
            by: None,
        })
        .is_err());
    // The Coordinator's own record: journaled, not sent back to it.
    let agent = f.coordinator_agent();
    let own = new_id(
        f.daemon
            .record_decision(NewDecision {
                kind: DecisionKind::Rule,
                text: "Releases go out on Tuesdays".into(),
                quote: None,
                source: None,
                run_id: None,
                workspace_id: None,
                by: Some(agent.0.clone()),
            })
            .unwrap(),
    );
    assert_eq!(own.workspace_id, workspace);
    assert!(own.message_id.is_none());
    assert_eq!(f.sent().len(), 2);
}

#[test]
fn records_replay_from_the_journal_and_old_payloads_read() {
    let mut f = Fixture::new("replay");
    let brief = f.brief();
    f.answer(&brief, "A", None, None, None);
    new_id(
        f.record(DecisionKind::Rule, "Never deploy on Fridays", None, None)
            .unwrap(),
    );
    let before = f.decisions();
    assert_eq!(before.len(), 2);
    let path = f.journal.clone();
    f.daemon = Daemon::in_memory().unwrap();
    f.daemon = Daemon::open(&path).unwrap();
    assert_eq!(f.daemon.journal.decisions().unwrap(), before);
    // A dedupe across the restart.
    let again = f
        .record(DecisionKind::Rule, "never deploy on fridays", None, None)
        .unwrap();
    assert_eq!(already(again), before[1].id);
    // A payload with nothing but its kind reads with defaults.
    let event: Event = serde_json::from_str(r#"{"kind":"decision-recorded"}"#).unwrap();
    let Event::DecisionRecorded { decision } = event else {
        panic!("not a decision");
    };
    assert_eq!(decision, RecordedDecision::default());
    // A journal without decisions (every journal before this stage).
    let fresh = Fixture::new("replay-old");
    assert!(fresh.decisions().is_empty());
}

#[test]
fn brief_answer_text_names_choice_checklist_and_text() {
    let brief = Brief {
        title: "Which repos?".into(),
        blocks: vec![BriefBlock::Checklist {
            items: ["web", "api"]
                .map(|id| BriefChecklistItem {
                    id: id.into(),
                    label: id.to_uppercase(),
                    checked: false,
                })
                .to_vec(),
        }],
        ..Default::default()
    };
    let answer = BriefAnswer {
        checked: vec!["api".into()],
        text: Some("  only the api\n for now ".into()),
        ..Default::default()
    };
    assert_eq!(
        brief_answer_text(&brief, &answer).unwrap(),
        "Which repos?: checked: API; \"only the api for now\""
    );
    assert!(brief_answer_text(&brief, &BriefAnswer::default()).is_none());
}

#[test]
fn roles_but_the_coordinator_are_told_to_record() {
    let mut f = Fixture::new("prompt");
    let workspace = f.workspace.clone();
    f.daemon.ensure_coordinator(&workspace).unwrap();
    let coordinator = f
        .daemon
        .journal
        .role(&workspace, COORDINATOR_ROLE)
        .unwrap()
        .unwrap();
    assert!(!role_context_prompt(&coordinator, "C:/ws").contains(DECISION_RECORDING));
    let other = Role {
        id: "role:check-host".into(),
        ..coordinator
    };
    assert!(role_context_prompt(&other, "C:/ws").contains(DECISION_RECORDING));
}
