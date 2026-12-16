//! The Coordinator's plan-level powers (ADR-008 sections 4, 5 and 7):
//! ownership, attribution, proposed plans, subscriptions and escalation,
//! against the role pane fixture (test fake agents, injectable clock).

use crate::role_duties::subscribed;
use crate::role_panes::*;
use crate::role_panes_tests::{Fixture, MINUTE};
use crate::*;

const DAY: u64 = 24 * 60 * MINUTE;

impl Fixture {
    /// The awake Coordinator's agent, woken by a message if it sleeps.
    fn coordinator_agent(&mut self) -> String {
        if self.agent().is_none() {
            self.send("user", "coordinator", "wake up", true).unwrap();
            self.pump();
        }
        self.agent().expect("the Coordinator woke").0
    }

    /// Create role `slug` subscribed to `subscriptions` (batch 5 minutes).
    fn add_role(&mut self, slug: &str, subscriptions: &[&str]) {
        self.daemon
            .execute(Command::RoleCreate {
                workspace_id: self.workspace.clone(),
                role_id: slug.into(),
                name: format!("Role {slug}"),
                charter: format!("Owns {slug}."),
                subscriptions: subscriptions.iter().map(|s| s.to_string()).collect(),
                batch_minutes: Some(5),
                model: None,
                budget_wakes: None,
                budget_tokens: None,
                stale_after_days: None,
                idle_minutes: None,
                by: None,
            })
            .unwrap();
    }

    fn role_pane(&self, slug: &str) -> PaneId {
        role_pane_id(&self.workspace, &role_id(slug))
    }

    fn role_agent(&mut self, slug: &str) -> String {
        let pane = self.role_pane(slug);
        if self.daemon.pane_agent(&pane).unwrap().is_none() {
            let to = role_id(slug);
            self.send("user", &to, "wake up", true).unwrap();
            self.pump();
        }
        self.daemon.pane_agent(&pane).unwrap().expect("woke").0
    }

    fn role(&self, slug: &str) -> Role {
        self.daemon
            .journal
            .role(&self.workspace, &role_id(slug))
            .unwrap()
            .unwrap()
    }

    fn run(&self, run_id: &RunId) -> Run {
        self.daemon.run_by_id(run_id).unwrap()
    }

    fn create_plan(&mut self, title: &str, by: Option<String>) -> Result<RunId, String> {
        let root = self.run(&self.plan.clone()).root;
        let seqs = self
            .daemon
            .execute(Command::RunCreate {
                name: title.into(),
                root,
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                by,
            })
            .map_err(|error| error.to_string())?;
        Ok(RunId(
            self.daemon.created_ids(&seqs)["run_id"]
                .as_str()
                .unwrap()
                .to_string(),
        ))
    }

    fn pause(&mut self, run_id: &RunId, paused: bool, by: &str) -> Result<Vec<u64>, String> {
        self.daemon
            .execute(Command::RunSetPaused {
                run_id: run_id.clone(),
                paused,
                stop_workers: false,
                by: Some(by.into()),
            })
            .map_err(|error| error.to_string())
    }

    fn orchestrator_notices(
        &self,
        run_id: &RunId,
        message_type: &str,
    ) -> Vec<OrchestrationMessage> {
        self.daemon
            .journal
            .messages_of_run(run_id)
            .unwrap()
            .into_iter()
            .filter(|message| message.to == "orchestrator" && message.message_type == message_type)
            .collect()
    }

    /// Workers start by hand only in `run_id`, so no worker launches.
    fn manual(&mut self, run_id: &RunId) {
        let settings = self.run(run_id).settings;
        self.daemon
            .execute(Command::RunSetSettings {
                run_id: run_id.clone(),
                settings: PlanSettings {
                    start_policy: StartPolicy::Manual,
                    ..settings
                },
            })
            .unwrap();
    }

    /// `command` from the role pane of `agent`, as `/cmd` runs it: stamped,
    /// checked, executed, then told to the plan it changed.
    fn as_role(&mut self, agent: &str, mut command: Command) -> Result<Vec<u64>, String> {
        self.daemon.stamp_role_caller(Some(agent), &mut command);
        self.daemon
            .check_role_caller(Some(agent), &command)
            .map_err(|error| error.to_string())?;
        let role = self.daemon.role_caller(Some(agent), &command).unwrap();
        let mut seqs = self
            .daemon
            .execute(command.clone())
            .map_err(|error| error.to_string())?;
        seqs.extend(self.daemon.role_command_done(&role, &command).unwrap());
        Ok(seqs)
    }

    /// Messages of `message_type` sent to role `slug`.
    fn role_messages(&self, slug: &str, message_type: &str) -> Vec<OrchestrationMessage> {
        let to = role_id(slug);
        self.daemon
            .journal
            .messages()
            .unwrap()
            .into_iter()
            .filter(|message| message.to == to && message.message_type == message_type)
            .collect()
    }

    fn put_to_sleep(&mut self, slug: &str) {
        let pane = self.role_pane(slug);
        if self.daemon.pane_agent(&pane).unwrap().is_some() {
            self.daemon.sleep_pane(&pane, SleepReason::Idle).unwrap();
        }
    }

    fn add_stage(&mut self, run_id: &RunId, by: Option<String>) -> Result<StageId, String> {
        self.daemon
            .execute(Command::PlanAddStage {
                run_id: run_id.clone(),
                stage_kind: StageKind::Implementor,
                title: "do it".into(),
                spec: String::new(),
                after: None,
                parallel_group: None,
                repos: Vec::new(),
                as_proposed: false,
                test_level: None,
                test_level_reason: None,
                by: by.map(AgentId),
                runs_on: None,
                cloud_primary: None,
                local_reason: None,
            })
            .map_err(|error| error.to_string())?;
        Ok(self
            .daemon
            .journal
            .stages_of_run(run_id)
            .unwrap()
            .last()
            .unwrap()
            .id
            .clone())
    }
}

#[test]
fn subscriptions_match_their_arguments() {
    assert!(subscribed("plan-landed", "plan-landed", &[]));
    assert!(subscribed(
        "check-failed",
        "check-failed",
        &["after-landing"]
    ));
    assert!(subscribed(
        "check-failed:after-landing",
        "check-failed",
        &["after-landing"]
    ));
    assert!(!subscribed(
        "check-failed:after-landing",
        "check-failed",
        &[]
    ));
    assert!(!subscribed(
        "check-failed:host",
        "check-failed",
        &["after-landing"]
    ));
    assert!(!subscribed("plan-created", "plan-landed", &[]));
}

/// The daily wake lists the role's overdue promises and those due today.
#[test]
fn the_daily_text_lists_overdue_promises() {
    let mut f = Fixture::new("promises");
    let body = "## Rules and promises\n\
        - rule · Never --force.\n  since: 2026-11-01\n\
        - promise · Svea live for Korslycke.\n  since: 2026-11-03\n  due: 2026-11-20\n\
        - promise · Invoice export for Ekbacken.\n  since: 2026-11-04\n  due: 2026-11-21\n\
        - promise · Admin redesign.\n  since: 2026-11-05\n  due: 2026-12-01\n\n\
        ## Facts\n\n## Decisions\n\n## Open items\n";
    f.daemon
        .save_role_state(&f.workspace, COORDINATOR_ROLE, Some(body.into()), None)
        .unwrap();
    let lines = crate::role_duties::promise_lines(&f.coordinator(), "2026-11-21");
    assert_eq!(
        lines,
        vec![
            "Overdue in your Rules and promises (1): keep them, or record in Decisions why they changed:",
            "- promise · Svea live for Korslycke. (due 2026-11-20)",
            "Due today in your Rules and promises:",
            "- promise · Invoice export for Ekbacken.",
        ]
    );
    assert!(crate::role_duties::promise_lines(&f.coordinator(), "2026-11-10").is_empty());
}

/// Top-level plans belong to the Coordinator, subplans to their parent; only
/// the owner pauses and orders, every change is attributed and told to the
/// plan's orchestrator; a claim needs the user's approval.
#[test]
fn only_the_owner_orders_and_pauses_and_the_orchestrator_hears_of_it() {
    let mut f = Fixture::new("own");
    let plan = f.plan.clone();
    assert_eq!(f.run(&plan).owner(), COORDINATOR_ROLE);
    let coordinator = f.coordinator_agent();
    f.add_role("check-host", &[]);
    let host = f.role_agent("check-host");

    // Another role may not touch the Coordinator's plan.
    let refused = f.pause(&plan, true, &host).unwrap_err();
    assert!(refused.contains("owned by role:coordinator"), "{refused}");
    let header = Command::RunSetPaused {
        run_id: plan.clone(),
        paused: true,
        stop_workers: false,
        by: None,
    };
    assert!(f.daemon.check_role_caller(Some(&host), &header).is_err());
    assert!(f
        .daemon
        .check_role_caller(Some(&coordinator), &header)
        .is_ok());

    // The owner pauses: attributed, and the orchestrator is told.
    f.pause(&plan, true, &coordinator).unwrap();
    let run = f.run(&plan);
    assert!(run.paused);
    assert_eq!(run.paused_by.as_deref(), Some(COORDINATOR_ROLE));
    let told = f.orchestrator_notices(&plan, "plan_changed_by_role");
    assert_eq!(told.len(), 1);
    assert!(told[0].body.contains("paused this plan") && told[0].body.contains(COORDINATOR_ROLE));
    f.pause(&plan, false, &coordinator).unwrap();
    assert_eq!(
        f.run(&plan).ownership.resumed_by.as_deref(),
        Some(COORDINATOR_ROLE)
    );

    // Waits: attributed, told; a subplan is its parent's.
    let other = f.create_plan("other", None).unwrap();
    f.daemon
        .execute(Command::RunEdit {
            run_id: plan.clone(),
            title: None,
            parent: None,
            waits: Some(vec![PlanWaitSpec {
                run_id: other.clone(),
                until: WaitUntil::Landed,
            }]),
            by: Some(coordinator.clone()),
        })
        .unwrap();
    assert_eq!(
        f.run(&plan).ownership.waits_set_by.as_deref(),
        Some(COORDINATOR_ROLE)
    );
    let told = f.orchestrator_notices(&plan, "plan_changed_by_role");
    assert!(told
        .last()
        .unwrap()
        .body
        .contains(&format!("wait for {} (landed)", other.0)));
    let child = {
        let root = f.run(&plan).root;
        let seqs = f
            .daemon
            .execute(Command::RunCreate {
                name: "child".into(),
                root,
                base_branches: Vec::new(),
                parent: Some(other.clone()),
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                by: None,
            })
            .unwrap();
        RunId(
            f.daemon.created_ids(&seqs)["run_id"]
                .as_str()
                .unwrap()
                .into(),
        )
    };
    assert_eq!(f.run(&child).owner(), format!("plan:{}", other.0));
    let refused = f.pause(&child, true, &coordinator).unwrap_err();
    assert!(refused.contains("is a subplan"), "{refused}");
    // The user is never refused.
    f.daemon
        .execute(Command::RunSetPaused {
            run_id: child.clone(),
            paused: true,
            stop_workers: false,
            by: None,
        })
        .unwrap();

    // A role's claim asks the user; approving it moves the plan.
    f.daemon
        .execute(Command::RoleClaimPlan {
            run_id: other.clone(),
            role_id: "check-host".into(),
            by: Some(host.clone()),
        })
        .unwrap();
    assert_eq!(
        f.run(&other).owner(),
        COORDINATOR_ROLE,
        "not before approval"
    );
    let refused = f
        .daemon
        .execute(Command::RoleClaimPlan {
            run_id: other.clone(),
            role_id: "check-host".into(),
            by: Some(coordinator.clone()),
        })
        .unwrap_err()
        .to_string();
    assert!(refused.contains("for itself only"), "{refused}");
    let briefs = f.daemon.open_daemon_briefs(BRIEF_KIND_ROLE_CLAIM).unwrap();
    assert_eq!(briefs.len(), 1);
    let brief = &briefs[0];
    assert_eq!(brief.to, BriefTarget::User);
    let answer = BriefAnswer {
        action: Some("approve".into()),
        ..Default::default()
    };
    f.daemon.apply_daemon_brief(brief, &answer, &[]).unwrap();
    let run = f.run(&other);
    assert_eq!(run.owner(), "role:check-host");
    assert_eq!(run.ownership.owner_set_by.as_deref(), Some("user"));
    assert_eq!(
        f.orchestrator_notices(&other, "plan_owner_changed").len(),
        1
    );
    f.pause(&other, true, &host).unwrap();
    let refused = f.pause(&other, false, &coordinator).unwrap_err();
    assert!(refused.contains("owned by role:check-host"), "{refused}");
    // The user gives it back.
    f.daemon
        .execute(Command::RoleClaimPlan {
            run_id: other.clone(),
            role_id: "coordinator".into(),
            by: None,
        })
        .unwrap();
    assert_eq!(f.run(&other).owner(), COORDINATOR_ROLE);
    assert!(f.run(&other).ownership.owner.is_none());
}

/// A role's plan is a proposal: its stages are proposed and the
/// workspace's Autonomy decides whether they are accepted. In a plan it
/// did not propose its stages are as asked (ADR-008 section 5, amended
/// 2026-11-21), and never the user's.
#[test]
fn a_roles_plan_is_a_proposal_under_each_autonomy() {
    let mut f = Fixture::new("proposal");
    let coordinator = f.coordinator_agent();
    let original = f.plan.clone();
    f.manual(&original);
    let added = f.add_stage(&original, Some(coordinator.clone())).unwrap();
    let added = f.daemon.journal.stage(&original, &added).unwrap().unwrap();
    assert!(added.accepted);
    assert_eq!(added.proposed_by, ProposedBy::Agent);
    let root = f.run(&original).root;
    let refused = f
        .daemon
        .execute(Command::RunCreate {
            name: "sub".into(),
            root,
            base_branches: Vec::new(),
            parent: Some(original.clone()),
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            by: Some(coordinator.clone()),
        })
        .unwrap_err()
        .to_string();
    assert!(refused.contains("does not add to plan"), "{refused}");

    for (stop, accepted) in [
        (None, false),
        (Some(AutonomyStop::AskFirst), false),
        (Some(AutonomyStop::AskOnChanges), false),
        (Some(AutonomyStop::BriefMe), true),
        (Some(AutonomyStop::FullAuto), true),
    ] {
        f.daemon
            .execute(Command::WorkspaceSetPlanSliderDefaults {
                workspace_id: f.workspace.clone(),
                defaults: stop.map(|stop| PlanSliderDefaults {
                    autonomy: Some(stop),
                    ..Default::default()
                }),
            })
            .unwrap();
        let run = f
            .create_plan(&format!("proposal {stop:?}"), Some(coordinator.clone()))
            .unwrap();
        let created = f.run(&run);
        assert_eq!(
            created.ownership.proposed_by.as_deref(),
            Some(COORDINATOR_ROLE)
        );
        assert_eq!(created.settings.auto_accept_stages, stop.map(|_| accepted));
        // Started by hand only, so no worker launches in this test.
        f.daemon
            .execute(Command::RunSetSettings {
                run_id: run.clone(),
                settings: PlanSettings {
                    start_policy: StartPolicy::Manual,
                    ..created.settings
                },
            })
            .unwrap();
        let stage = f.add_stage(&run, Some(coordinator.clone())).unwrap();
        let stage = f.daemon.journal.stage(&run, &stage).unwrap().unwrap();
        assert_eq!(stage.proposed_by, ProposedBy::Agent, "{stop:?}");
        assert_eq!(stage.accepted, accepted, "{stop:?}");
        assert_eq!(stage.auto_accepted, accepted, "{stop:?}");
    }
}

/// Each subscribed event queues one daemon message for the role, and the
/// role wakes once for it, batched like any message.
#[test]
fn each_subscription_wakes_its_role_once() {
    let mut f = Fixture::new("subs");
    f.daemon.sleep.roles.duty.tz_offset_minutes = Some(0);
    f.add_role(
        "watcher",
        &[
            "plan-landed",
            "plan-created",
            "plan-archived",
            "check-failed",
            "brief-escalated",
            "daily:09:30",
        ],
    );
    let coordinator = f.coordinator();
    assert_eq!(
        coordinator.subscriptions,
        vec![
            "plan-landed",
            "check-failed:after-landing",
            "brief-escalated",
            "daily:08:00"
        ]
    );
    let plan = f.plan.clone();
    let expect_one_wake = |f: &mut Fixture, message_type: &str, trigger: &dyn Fn(&mut Fixture)| {
        let before = f.role("watcher").last_wake;
        trigger(f);
        let sent = f.role_messages("watcher", message_type);
        assert_eq!(sent.len(), 1, "one {message_type} message");
        f.pump();
        let wake = f.role("watcher").last_wake.expect("woke");
        assert_ne!(
            Some(&wake),
            before.as_ref(),
            "a new wake for {message_type}"
        );
        assert_eq!(wake.messages, vec![sent[0].id.clone()], "{message_type}");
        f.pump();
        assert_eq!(f.role("watcher").last_wake, Some(wake), "no second wake");
        f.put_to_sleep("watcher");
        f.put_to_sleep("coordinator");
        f.advance(6 * MINUTE);
    };

    expect_one_wake(&mut f, "plan_created", &|f| {
        f.create_plan("new work", None).unwrap();
    });
    assert!(
        f.role_messages("coordinator", "plan_created").is_empty(),
        "the Coordinator does not subscribe to it"
    );

    expect_one_wake(&mut f, "plan_landed", &|f| {
        let since = f.daemon.journal.latest_seq().unwrap();
        f.daemon
            .journal
            .append(&Event::RunLanded {
                run_id: plan.clone(),
                repo: String::new(),
                base_branch: "main".into(),
                from: "a".repeat(40),
                to: "b".repeat(40),
                at: "1".into(),
                overrides: Vec::new(),
            })
            .unwrap();
        f.daemon.notify_plan_landed(&plan, since).unwrap();
    });
    assert_eq!(f.role_messages("coordinator", "plan_landed").len(), 1);

    let check = |purpose: &str| -> Check {
        serde_json::from_value(serde_json::json!({
            "id": "check-7",
            "run_id": plan.0,
            "purpose": purpose,
            "commands": [],
            "timeout_secs": 60,
            "log_path": "x.log",
            "started_at": "1",
            "started_by": "daemon",
            "status": "fail",
            "failing_command": "cargo test",
        }))
        .unwrap()
    };
    let attempt_check = check("attempt");
    expect_one_wake(&mut f, "check_failed", &|f| {
        f.daemon.notify_check_failed(&attempt_check).unwrap();
    });
    assert!(
        f.role_messages("coordinator", "check_failed").is_empty(),
        "the Coordinator hears of after-landing checks only"
    );
    f.daemon
        .notify_check_failed(&check("after-landing"))
        .unwrap();
    assert_eq!(f.role_messages("coordinator", "check_failed").len(), 1);
    assert_eq!(f.role_messages("watcher", "check_failed").len(), 2);
    f.pump();
    f.put_to_sleep("watcher");
    f.put_to_sleep("coordinator");
    f.advance(6 * MINUTE);

    expect_one_wake(&mut f, "brief_escalated", &|f| {
        let (_, _) = f
            .daemon
            .create_brief(
                crate::briefs::NewBrief {
                    run_id: plan.clone(),
                    from: "agent-worker".into(),
                    attempt_id: None,
                    stage_id: None,
                    to: Some(BriefTarget::Orchestrator),
                    urgency: BriefUrgency::Soon,
                    title: "Which base?".into(),
                    blocks: Vec::new(),
                    answer_spec: None,
                    default_answer: None,
                    timeout_secs: None,
                    needs_desk: false,
                    kind: None,
                    permission: None,
                    actions: Vec::new(),
                },
                None,
            )
            .unwrap();
        let brief = f.daemon.journal.open_briefs().unwrap().pop().unwrap();
        f.daemon.notify_brief_escalated(&brief).unwrap();
    });

    expect_one_wake(&mut f, "plan_archived", &|f| {
        f.daemon
            .execute(Command::RunSetArchived {
                run_id: plan.clone(),
                archived: true,
            })
            .unwrap();
    });

    // Daily: not on the day the role first showed up (its first comes the
    // next day), then once after 09:30 (the fixture starts at 08:00 UTC),
    // and not again that day.
    f.advance(2 * 60 * MINUTE);
    f.pump();
    assert!(f.role_messages("watcher", "role_daily").is_empty());
    expect_one_wake(&mut f, "role_daily", &|f| {
        f.advance(DAY);
        f.daemon.pump_role_duties().unwrap();
    });
    let daily = &f.role_messages("watcher", "role_daily")[0];
    assert!(daily.body.contains("active plan"), "{}", daily.body);
    f.advance(MINUTE);
    f.pump();
    assert_eq!(f.role_messages("watcher", "role_daily").len(), 1);
}

/// A role message nobody took up within the escalation time after the
/// role's batch window goes to the user once; so do the messages of a role
/// that cannot start.
#[test]
fn unhandled_role_messages_and_unstartable_roles_go_to_the_user() {
    let mut f = Fixture::new("escalate");
    f.add_role("slow", &[]);
    let sent = f.send("user", "role:slow", "please look", false).unwrap();
    // Seen now; the wake pump is left out, so nothing takes it up.
    f.daemon.pump_role_duties().unwrap();
    let escalations = |f: &Fixture| {
        f.daemon
            .open_daemon_briefs(BRIEF_KIND_ROLE_ESCALATION)
            .unwrap()
    };
    f.advance(2 * MINUTE);
    f.daemon.pump_role_duties().unwrap();
    assert!(escalations(&f).is_empty(), "not yet");
    f.advance(2 * MINUTE);
    f.daemon.pump_role_duties().unwrap();
    let briefs = escalations(&f);
    assert_eq!(briefs.len(), 1);
    assert_eq!(briefs[0].to, BriefTarget::User);
    let text = serde_json::to_string(&briefs[0].blocks).unwrap();
    assert!(
        text.contains(&sent) && text.contains("did not take them up"),
        "{text}"
    );
    f.advance(5 * MINUTE);
    f.daemon.pump_role_duties().unwrap();
    assert_eq!(escalations(&f).len(), 1, "escalated once");
    assert!(
        f.message(&sent).delivered_at.is_none(),
        "still queued for the role"
    );

    // A role that cannot start: its waiting messages go to the user at once.
    f.add_role("broken", &[]);
    let waiting = f
        .send("user", "role:broken", "are you there?", false)
        .unwrap();
    let broken = f.role("broken");
    f.daemon
        .role_wake_failed(&broken, "no agent CLI found")
        .unwrap();
    let briefs = escalations(&f);
    assert_eq!(briefs.len(), 2);
    let text = serde_json::to_string(&briefs.last().unwrap().blocks).unwrap();
    assert!(
        text.contains(&waiting) && text.contains("could not start"),
        "{text}"
    );
}

/// A plan a role creates with no stages starts (ADR-008 section 5,
/// amended 2026-11-21): `plan start` launches its orchestrator, told who
/// started it and what to plan; the user's plan starts the same way. A
/// second start launches no second orchestrator; paused plans are refused.
#[test]
fn starting_a_stage_less_plan_launches_its_orchestrator() {
    let mut f = Fixture::new("start");
    let coordinator = f.coordinator_agent();
    let plan = f
        .create_plan("follow-up", Some(coordinator.clone()))
        .unwrap();
    assert!(f.daemon.journal.stages_of_run(&plan).unwrap().is_empty());
    assert!(f.daemon.live_orchestrator(&plan).unwrap().is_none());
    let start = |run_id: &RunId, request: Option<&str>| Command::RunStart {
        run_id: run_id.clone(),
        request: request.map(str::to_string),
        by: None,
    };
    f.as_role(&coordinator, start(&plan, Some("Fix the flaky login test")))
        .unwrap();
    let orchestrator = f
        .daemon
        .live_orchestrator(&plan)
        .unwrap()
        .expect("its orchestrator launched");
    let told = f.orchestrator_notices(&plan, "plan_started");
    assert_eq!(told.len(), 1);
    assert!(
        told[0].subject.contains(COORDINATOR_ROLE),
        "{}",
        told[0].subject
    );
    let body = &told[0].body;
    assert!(
        body.starts_with("role:coordinator started this plan and it has no stages yet: plan them"),
        "{body}"
    );
    assert!(
        body.contains("Request:\nFix the flaky login test"),
        "{body}"
    );
    assert!(
        body.contains("sambl message send --to role:coordinator"),
        "{body}"
    );
    // The start tells on its own: no second notice for it.
    assert!(f
        .orchestrator_notices(&plan, "plan_changed_by_role")
        .is_empty());
    f.as_role(&coordinator, start(&plan, None)).unwrap();
    assert_eq!(
        f.daemon.live_orchestrator(&plan).unwrap(),
        Some(orchestrator)
    );
    let orchestrators = f
        .daemon
        .journal
        .panes()
        .unwrap()
        .into_iter()
        .filter(|pane| pane.run_id == plan && pane.title.contains("orchestrator"))
        .count();
    assert_eq!(orchestrators, 1);

    // The user's own stage-less plan starts the same way.
    let mine = f.create_plan("mine", None).unwrap();
    f.daemon.execute(start(&mine, None)).unwrap();
    assert!(f.daemon.live_orchestrator(&mine).unwrap().is_some());
    let told = f.orchestrator_notices(&mine, "plan_started");
    assert!(
        told[0]
            .body
            .starts_with("The user started this plan and it has no stages yet"),
        "{}",
        told[0].body
    );

    let paused = f.create_plan("paused", None).unwrap();
    f.pause(&paused, true, "user").unwrap();
    let why = f
        .daemon
        .execute(start(&paused, None))
        .unwrap_err()
        .to_string();
    assert!(why.contains("is paused"), "{why}");
    assert!(f.daemon.live_orchestrator(&paused).unwrap().is_none());
}

/// Stage adds, accepts, edits and status changes, plan settings and a
/// rename from a role pane are attributed to the role and told to the
/// plan's orchestrator; a change to no plan (global settings) is not.
#[test]
fn a_roles_changes_to_a_plan_are_attributed_and_told() {
    let mut f = Fixture::new("attribute");
    let coordinator = f.coordinator_agent();
    let plan = f.plan.clone();
    f.manual(&plan);
    let add = |plan: &RunId, title: &str, as_proposed: bool| Command::PlanAddStage {
        run_id: plan.clone(),
        stage_kind: StageKind::Implementor,
        title: title.into(),
        spec: "spec".into(),
        after: None,
        parallel_group: None,
        repos: Vec::new(),
        as_proposed,
        test_level: None,
        test_level_reason: None,
        by: None,
        runs_on: None,
        cloud_primary: None,
        local_reason: None,
    };
    let last = |f: &Fixture| {
        f.daemon
            .journal
            .stages_of_run(&plan)
            .unwrap()
            .last()
            .unwrap()
            .clone()
    };
    f.as_role(&coordinator, add(&plan, "first", false)).unwrap();
    let first = last(&f);
    assert!(first.accepted);
    assert_eq!(first.proposed_by, ProposedBy::Agent);
    f.as_role(&coordinator, add(&plan, "second", true)).unwrap();
    let second = last(&f);
    assert!(!second.accepted);
    f.as_role(
        &coordinator,
        Command::PlanAcceptProposed {
            run_id: plan.clone(),
            stage_id: second.id.clone(),
        },
    )
    .unwrap();
    assert!(last(&f).accepted);
    f.as_role(
        &coordinator,
        Command::PlanEditStage {
            run_id: plan.clone(),
            stage_id: second.id.clone(),
            stage_kind: None,
            title: None,
            spec: Some("a better spec".into()),
            parallel_group: None,
            repos: None,
            test_level: None,
            clear_test_level: false,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        },
    )
    .unwrap();
    assert_eq!(last(&f).spec, "a better spec");
    f.as_role(
        &coordinator,
        Command::PlanUpdateStage {
            run_id: plan.clone(),
            stage_id: first.id.clone(),
            status: StageStatus::Skipped,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        },
    )
    .unwrap();
    let settings = f.run(&plan).settings;
    f.as_role(
        &coordinator,
        Command::RunSetSettings {
            run_id: plan.clone(),
            settings: PlanSettings {
                max_workers: Some(1),
                ..settings
            },
        },
    )
    .unwrap();
    f.as_role(
        &coordinator,
        Command::RunEdit {
            run_id: plan.clone(),
            title: Some("renamed".into()),
            parent: None,
            waits: None,
            by: None,
        },
    )
    .unwrap();
    let told: Vec<String> = f
        .orchestrator_notices(&plan, "plan_changed_by_role")
        .into_iter()
        .map(|message| message.body)
        .collect();
    let expected = [
        "added the stage \"first\"".to_string(),
        "proposed the stage \"second\"".to_string(),
        format!("accepted stage {}", second.id.0),
        format!("edited stage {}", second.id.0),
        format!("set stage {} to skipped", first.id.0),
        "changed this plan's settings".to_string(),
        "renamed this plan to \"renamed\"".to_string(),
    ];
    assert_eq!(told.len(), expected.len(), "{told:#?}");
    for (body, what) in told.iter().zip(&expected) {
        assert!(
            body.starts_with(&format!("Coordinator (role:coordinator) {what}.")),
            "{body}"
        );
    }

    // Global settings change no plan: allowed, nothing told.
    let global = f.daemon.snapshot().unwrap().settings;
    f.as_role(&coordinator, Command::SettingsSet { settings: global })
        .unwrap();
    assert_eq!(
        f.orchestrator_notices(&plan, "plan_changed_by_role").len(),
        expected.len()
    );
}
