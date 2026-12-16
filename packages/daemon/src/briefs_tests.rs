//! Briefs (`briefs`): answers reach a waiting CLI or the asker's session,
//! the first answer wins, timeouts take the default, and blocking briefs
//! hold their stage. Panes run the fake `claude` from `sambl-test-fakes`.
//! Never a real agent.

use crate::trust_tests::{typed, Fixture};
use crate::*;
use sambl_natives::scratch::TempGuard;
use std::sync::atomic::{AtomicU64, Ordering};

fn running_attempt(daemon: &mut Daemon, run: &RunId, agent: &AgentId, attempt: &str) {
    daemon
        .journal
        .append(&Event::StageAdded {
            run_id: run.clone(),
            stage: Stage {
                id: StageId(format!("stage-{attempt}")),
                kind: StageKind::Implementor,
                title: "Work".into(),
                spec: String::new(),
                status: StageStatus::Running,
                progress: 0.5,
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
                auto_added: false,
                runs_on: None,
                cloud_primary: None,
                local_reason: None,
            },
            after: None,
        })
        .unwrap();
    daemon
        .journal
        .append(&Event::AttemptCreated {
            attempt: StageAttempt {
                briefed_knowledge: Vec::new(),
                start_commits: Vec::new(),
                cloud: None,
                handover: None,
                brief_sections: None,
                id: attempt.into(),
                run_id: run.clone(),
                stage_id: StageId(format!("stage-{attempt}")),
                number: 1,
                status: AttemptStatus::Running,
                agent_id: Some(agent.clone()),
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
}

fn stage_status(daemon: &Daemon, run: &RunId, attempt: &str) -> StageStatus {
    daemon
        .journal
        .stage(run, &StageId(format!("stage-{attempt}")))
        .unwrap()
        .unwrap()
        .status
}

fn ask(
    daemon: &mut Daemon,
    run: &RunId,
    agent: &AgentId,
    attempt: &str,
    title: &str,
    default: Option<&str>,
) -> String {
    daemon
        .execute(Command::BriefCreate {
            run_id: run.clone(),
            from: agent.0.clone(),
            attempt_id: Some(attempt.into()),
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Blocking,
            title: title.into(),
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
            answer_spec: None,
            default_answer: default.map(|choice| BriefAnswer {
                choice: Some(choice.into()),
                ..Default::default()
            }),
            timeout_secs: default.map(|_| 60),
            needs_desk: false,
            brief_kind: None,
            permission: None,
        })
        .unwrap();
    daemon.journal.briefs().unwrap().pop().unwrap().id
}

fn answer(daemon: &mut Daemon, id: &str, choice: &str) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::BriefAnswer {
        brief_id: id.into(),
        answer: BriefAnswer {
            choice: Some(choice.into()),
            ..Default::default()
        },
        by: None,
        by_id: None,
    })
}

fn brief(daemon: &Daemon, id: &str) -> Brief {
    daemon.journal.brief(id).unwrap().unwrap()
}

#[test]
fn an_answer_goes_to_a_waiting_cli_else_into_the_session_and_only_once() {
    let mut f = Fixture::new("brief-delivery");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    let (agent, tee) = f.spawn(&run, "pane-attempt-b");
    running_attempt(&mut f.daemon, &run, &agent, "attempt-b");
    f.pump_for(200);

    // A CLI waits: the answer is its, nothing is typed.
    let first = ask(&mut f.daemon, &run, &agent, "attempt-b", "Cache?", None);
    assert_eq!(
        stage_status(&f.daemon, &run, "attempt-b"),
        StageStatus::Blocked
    );
    assert!(f.daemon.poll_brief_wait(&first).unwrap().is_open());
    let before = typed(&tee).len();
    answer(&mut f.daemon, &first, "option b").unwrap();
    assert_eq!(
        stage_status(&f.daemon, &run, "attempt-b"),
        StageStatus::Running
    );
    let waited = f.daemon.poll_brief_wait(&first).unwrap();
    assert_eq!(waited.status, BriefStatus::Answered);
    assert_eq!(waited.answer.unwrap().choice.as_deref(), Some("B"));
    assert_eq!(waited.delivered_via, Some(BriefDelivery::Wait));
    f.pump_for(300);
    let typed_since = String::from_utf8_lossy(&typed(&tee)[before..]).into_owned();
    assert!(
        !typed_since.contains("Answer to your brief"),
        "{typed_since:?}"
    );

    // A second answer, from another device, is refused.
    let late = answer(&mut f.daemon, &first, "A").unwrap_err().to_string();
    assert!(late.contains("already answered by user"), "{late}");
    assert_eq!(
        brief(&f.daemon, &first).answer.unwrap().choice.as_deref(),
        Some("B")
    );

    // Nobody waits: the answer is typed into the asker's session.
    let second = ask(&mut f.daemon, &run, &agent, "attempt-b", "Retry?", None);
    answer(&mut f.daemon, &second, "A").unwrap();
    f.pump_until("the answer typed into the session", |_| {
        String::from_utf8_lossy(&typed(&tee)).contains("Answer to your brief Retry?: Option A")
    });
    assert_eq!(
        brief(&f.daemon, &second).delivered_via,
        Some(BriefDelivery::Session)
    );
    f.daemon
        .execute(Command::AgentKill { agent_id: agent })
        .unwrap();
}

#[test]
fn timeouts_take_the_default_except_while_paused_and_ended_attempts_expire() {
    let dir = TempGuard::new("briefs-timeout");
    let mut daemon = Daemon::in_memory().unwrap();
    let clock = Arc::new(AtomicU64::new(1_000_000));
    let now = Arc::clone(&clock);
    daemon.set_clock(Arc::new(move || now.load(Ordering::SeqCst)));
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "briefs".into(),
            root: dir.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs[0].id.clone();
    let agent = AgentId("agent-w".into());
    running_attempt(&mut daemon, &run, &agent, "attempt-t");

    let timed = ask(&mut daemon, &run, &agent, "attempt-t", "Ship?", Some("B"));
    clock.fetch_add(30_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    assert!(brief(&daemon, &timed).is_open());
    // A paused plan's timeout doesn't run.
    let pause = |daemon: &mut Daemon, paused: bool| {
        daemon
            .execute(Command::RunSetPaused {
                run_id: run.clone(),
                paused,
                stop_workers: false,
                by: None,
            })
            .unwrap();
    };
    pause(&mut daemon, true);
    clock.fetch_add(60_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    assert!(brief(&daemon, &timed).is_open(), "held while paused");
    pause(&mut daemon, false);
    daemon.tick_briefs().unwrap();
    let answered = brief(&daemon, &timed);
    assert_eq!(answered.status, BriefStatus::Answered);
    assert_eq!(answered.answered_by, Some(BriefResponder::Timeout));
    assert_eq!(answered.answer.unwrap().choice.as_deref(), Some("B"));
    assert_eq!(
        stage_status(&daemon, &run, "attempt-t"),
        StageStatus::Running
    );

    // Without a default it stays open.
    let open = ask(&mut daemon, &run, &agent, "attempt-t", "Rename?", None);
    clock.fetch_add(3_600_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    assert!(brief(&daemon, &open).is_open());
    daemon
        .execute(Command::BriefWithdraw {
            brief_id: open.clone(),
            reason: Some("found it".into()),
        })
        .unwrap();
    assert_eq!(brief(&daemon, &open).status, BriefStatus::Withdrawn);
    assert_eq!(
        stage_status(&daemon, &run, "attempt-t"),
        StageStatus::Running
    );

    // The attempt ends: its open brief expires.
    let orphan = ask(&mut daemon, &run, &agent, "attempt-t", "Keep?", None);
    daemon
        .journal
        .append(&Event::AttemptFinished {
            attempt_id: "attempt-t".into(),
            status: AttemptStatus::Failed,
            finished_at: "1".into(),
            exit_reason: None,
        })
        .unwrap();
    daemon.tick_briefs().unwrap();
    assert_eq!(brief(&daemon, &orphan).status, BriefStatus::Expired);
}

#[test]
fn wait_until_at_my_desk_marks_the_brief_and_keeps_it_open() {
    let dir = TempGuard::new("briefs-desk");
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "briefs".into(),
            root: dir.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs[0].id.clone();
    let agent = AgentId("agent-d".into());
    running_attempt(&mut daemon, &run, &agent, "attempt-d");
    let id = ask(&mut daemon, &run, &agent, "attempt-d", "Diff ok?", None);
    let mark = |daemon: &mut Daemon, needs_desk: bool| {
        daemon.execute(Command::BriefSetNeedsDesk {
            brief_id: id.clone(),
            needs_desk,
        })
    };
    assert_eq!(mark(&mut daemon, true).unwrap().len(), 1);
    assert!(
        mark(&mut daemon, true).unwrap().is_empty(),
        "already marked"
    );
    let marked = brief(&daemon, &id);
    assert!(marked.needs_desk && marked.is_open());
    answer(&mut daemon, &id, "A").unwrap();
    let late = mark(&mut daemon, false).unwrap_err().to_string();
    assert!(late.contains("already answered"), "{late}");
}

/// A plan in an in-memory daemon on a test clock, with an orchestrator pane
/// (asleep: no process) and a worker on a running stage.
fn routed_plan(name: &str) -> (Daemon, Arc<AtomicU64>, RunId, AgentId, TempGuard) {
    let dir = TempGuard::unique(&format!("briefs-{name}"));
    let mut daemon = Daemon::in_memory().unwrap();
    let clock = Arc::new(AtomicU64::new(1_000_000));
    let now = Arc::clone(&clock);
    daemon.set_clock(Arc::new(move || now.load(Ordering::SeqCst)));
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: name.into(),
            root: dir.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs[0].id.clone();
    let pane: Pane = serde_json::from_value(serde_json::json!({
        "id": "pane-orch", "run_id": run.0, "title": "orchestrator",
    }))
    .unwrap();
    daemon
        .journal
        .append(&Event::AgentSpawned {
            agent: Agent {
                id: AgentId("agent-orch".into()),
                profile: "orchestrator".into(),
                run_id: run.clone(),
                pane_id: pane.id.clone(),
            },
            pane,
        })
        .unwrap();
    let worker = AgentId("agent-w".into());
    running_attempt(&mut daemon, &run, &worker, "attempt-r");
    (daemon, clock, run, worker, dir)
}

fn raise(
    daemon: &mut Daemon,
    run: &RunId,
    from: &AgentId,
    attempt: Option<&str>,
    to: Option<BriefTarget>,
    kind: Option<&str>,
    needs_desk: bool,
) -> Brief {
    daemon
        .execute(Command::BriefCreate {
            run_id: run.clone(),
            from: from.0.clone(),
            attempt_id: attempt.map(str::to_string),
            stage_id: None,
            to,
            urgency: BriefUrgency::Soon,
            title: "Which cache?".into(),
            blocks: vec![BriefBlock::Choice {
                options: ["redis", "memory"]
                    .map(|id| BriefOption {
                        id: id.into(),
                        label: id.into(),
                        description: None,
                    })
                    .to_vec(),
                recommended: Some("memory".into()),
            }],
            answer_spec: None,
            default_answer: None,
            timeout_secs: None,
            needs_desk,
            brief_kind: kind.map(str::to_string),
            permission: None,
        })
        .unwrap();
    daemon.journal.briefs().unwrap().pop().unwrap()
}

#[test]
fn worker_briefs_go_to_the_orchestrator_first_and_human_kinds_to_the_user() {
    let (mut daemon, clock, run, worker, _dir) = routed_plan("routing");

    // A worker's brief goes to the orchestrator, told how to answer it.
    let routed = raise(
        &mut daemon,
        &run,
        &worker,
        Some("attempt-r"),
        None,
        None,
        false,
    );
    assert_eq!(routed.to, BriefTarget::Orchestrator);
    let message = daemon.journal.messages().unwrap().pop().unwrap();
    assert_eq!(message.to, "orchestrator");
    assert!(
        message
            .body
            .contains(&format!("sambl brief answer {} --choice", routed.id))
            && message
                .body
                .contains(&format!("sambl brief escalate {} --note", routed.id)),
        "{}",
        message.body
    );

    // Kinds a person must decide, desk briefs and `--to user` go to the user.
    for (kind, desk, to) in [
        (Some(BRIEF_KIND_APPROVAL), false, None),
        (Some(BRIEF_KIND_DEPLOY), false, None),
        (Some(BRIEF_KIND_CREDENTIALS), false, None),
        (None, true, None),
        (None, false, Some(BriefTarget::User)),
    ] {
        let brief = raise(
            &mut daemon,
            &run,
            &worker,
            Some("attempt-r"),
            to,
            kind,
            desk,
        );
        assert_eq!(brief.to, BriefTarget::User, "{kind:?} desk={desk}");
        assert!(brief.escalate_at.is_none());
    }
    // The orchestrator's own brief goes to the user.
    let own = raise(
        &mut daemon,
        &run,
        &AgentId("agent-orch".into()),
        None,
        None,
        None,
        false,
    );
    assert_eq!(own.to, BriefTarget::User);

    // The orchestrator escalates with a note: the user sees both.
    daemon
        .execute(Command::BriefEscalate {
            brief_id: routed.id.clone(),
            by: Some("agent-orch".into()),
            note: Some("Both work; memory is simpler. Your call on ops cost.".into()),
        })
        .unwrap();
    let escalated = brief(&daemon, &routed.id);
    assert_eq!(escalated.to, BriefTarget::User);
    assert_eq!(escalated.title, "Which cache?");
    assert_eq!(escalated.escalated_by.as_deref(), Some("agent-orch"));
    assert!(escalated
        .escalation_note
        .as_deref()
        .is_some_and(|note| note.contains("memory is simpler")));

    // Nobody answers or escalates: after the escalation time (3 min by
    // default) it goes to the user by itself, but not while paused.
    let quiet = raise(
        &mut daemon,
        &run,
        &worker,
        Some("attempt-r"),
        None,
        None,
        false,
    );
    clock.fetch_add(60_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    assert_eq!(brief(&daemon, &quiet.id).to, BriefTarget::Orchestrator);
    let pause = |daemon: &mut Daemon, paused: bool| {
        daemon
            .execute(Command::RunSetPaused {
                run_id: run.clone(),
                paused,
                stop_workers: false,
                by: None,
            })
            .unwrap();
    };
    pause(&mut daemon, true);
    clock.fetch_add(180_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    assert_eq!(
        brief(&daemon, &quiet.id).to,
        BriefTarget::Orchestrator,
        "held while paused"
    );
    pause(&mut daemon, false);
    daemon.tick_briefs().unwrap();
    let auto = brief(&daemon, &quiet.id);
    assert_eq!(auto.to, BriefTarget::User);
    assert_eq!(auto.escalated_by.as_deref(), Some(BRIEF_FROM_DAEMON));
    assert!(auto.escalation_note.is_none());
}

#[test]
fn a_waiting_worker_goes_to_the_orchestrator_first() {
    let (mut daemon, clock, run, _worker, _dir) = routed_plan("waiting");
    let mut item = AttentionItem {
        id: "waiting-agent-w".into(),
        label: "Should I drop the old table?".into(),
        run_id: Some(run.clone()),
        kind: Some(ATTENTION_WAITING.into()),
        attempt_id: Some("attempt-r".into()),
        agent_id: Some(AgentId("agent-w".into())),
        waiting: Some(WaitingTone::Question),
        ..Default::default()
    };
    daemon
        .route_attention(&mut item, crate::briefs::orchestrator_brief_text, true)
        .unwrap();
    assert_eq!(
        item.route.as_ref().map(|route| route.to),
        Some(BriefTarget::Orchestrator)
    );
    assert!(daemon
        .journal
        .messages()
        .unwrap()
        .last()
        .is_some_and(|message| message
            .body
            .contains("sambl brief answer waiting-agent-w --text")));
    daemon
        .journal
        .append(&Event::AttentionUpserted { item })
        .unwrap();
    let projected = |daemon: &Daemon| {
        daemon
            .snapshot()
            .unwrap()
            .briefs
            .into_iter()
            .find(|brief| brief.id == "waiting-agent-w")
            .unwrap()
    };
    assert_eq!(projected(&daemon).to, BriefTarget::Orchestrator);
    clock.fetch_add(181_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    assert_eq!(projected(&daemon).to, BriefTarget::User);
}

#[test]
fn the_proposed_stages_brief_accepts_the_picked_stages_and_removes_the_rest() {
    let (mut daemon, clock, run, _worker, _dir) = routed_plan("proposed");
    for title in ["Schema", "API", "Docs"] {
        daemon
            .execute(Command::PlanAddStage {
                run_id: run.clone(),
                stage_kind: StageKind::Implementor,
                title: title.into(),
                spec: format!("Build the {title}"),
                after: None,
                as_proposed: true,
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
    }
    let proposals = |daemon: &Daemon| {
        daemon
            .journal
            .open_briefs()
            .unwrap()
            .into_iter()
            .filter(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_PROPOSED_STAGES))
            .collect::<Vec<_>>()
    };
    // The burst settles before the one brief is raised.
    daemon.tick_briefs().unwrap();
    assert!(proposals(&daemon).is_empty());
    clock.fetch_add(20_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    let open = proposals(&daemon);
    assert_eq!(open.len(), 1);
    let approval = &open[0];
    assert_eq!(approval.title, "Accept 3 proposed stages?");
    assert_eq!(approval.to, BriefTarget::User);
    let stages = daemon.journal.stages_of_run(&run).unwrap();
    let id = |title: &str| {
        stages
            .iter()
            .find(|stage| stage.title == title)
            .unwrap()
            .id
            .0
            .clone()
    };
    daemon
        .execute(Command::BriefAnswer {
            brief_id: approval.id.clone(),
            answer: BriefAnswer {
                choice: Some("pick".into()),
                checked: vec![id("Schema"), id("Docs")],
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    let after = daemon.journal.stages_of_run(&run).unwrap();
    let accepted = |title: &str| {
        after
            .iter()
            .find(|stage| stage.title == title)
            .map(|stage| stage.accepted)
    };
    assert_eq!(accepted("Schema"), Some(true));
    assert_eq!(accepted("Docs"), Some(true));
    assert_eq!(accepted("API"), None, "removed");
    assert_eq!(brief(&daemon, &approval.id).status, BriefStatus::Answered);
    clock.fetch_add(20_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    assert!(proposals(&daemon).is_empty(), "nothing left to accept");
}

#[test]
fn a_done_report_offers_follow_up_and_why_but_no_merge() {
    let (mut daemon, _clock, run, _worker, _dir) = routed_plan("done-report");
    let stage = daemon
        .journal
        .stage(&run, &StageId("stage-attempt-r".into()))
        .unwrap()
        .unwrap();
    daemon
        .raise_done_report(&run, &stage, AttemptStatus::Succeeded, "Added the cache.")
        .unwrap();
    let report = daemon.journal.open_briefs().unwrap().pop().unwrap();
    assert_eq!(report.kind.as_deref(), Some(BRIEF_KIND_DONE_REPORT));
    assert_eq!(report.urgency, BriefUrgency::Fyi);
    assert_eq!(report.to, BriefTarget::User);
    let actions: Vec<&str> = report.actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(actions, ["follow-up", "ask-why", "ok"]);
    daemon
        .execute(Command::BriefAnswer {
            brief_id: report.id.clone(),
            answer: BriefAnswer {
                action: Some("follow-up".into()),
                text: Some("Also cache the search page".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    let asked = daemon.journal.messages().unwrap().pop().unwrap();
    assert_eq!(asked.to, "orchestrator");
    assert!(
        asked.body.contains("propose a follow-up") && asked.body.contains("search page"),
        "{}",
        asked.body
    );
    assert_eq!(brief(&daemon, &report.id).status, BriefStatus::Answered);
}

fn ask_permission(daemon: &mut Daemon, run: &RunId, agent: &AgentId, attempt: &str) -> String {
    let result = daemon.execute(Command::BriefCreate {
        run_id: run.clone(),
        from: agent.0.clone(),
        attempt_id: Some(attempt.into()),
        stage_id: None,
        to: Some(BriefTarget::User),
        urgency: BriefUrgency::Blocking,
        title: "Allow Bash: npm test?".into(),
        blocks: vec![BriefBlock::Choice {
            options: [PERMISSION_ALLOW, PERMISSION_ALWAYS, PERMISSION_DENY]
                .map(|id| BriefOption {
                    id: id.into(),
                    label: id.into(),
                    description: None,
                })
                .to_vec(),
            recommended: None,
        }],
        answer_spec: None,
        default_answer: None,
        timeout_secs: Some(600),
        needs_desk: false,
        brief_kind: Some(BRIEF_KIND_PERMISSION.into()),
        permission: Some(BriefPermission {
            tool: "Bash".into(),
            rules: vec!["Bash(npm test:*)".into()],
        }),
    });
    result.unwrap();
    daemon.journal.briefs().unwrap().pop().unwrap().id
}

/// A permission brief: only a person answers it, the answer waits for its
/// hook (never typed in), "Always allow" extends only that pane's own
/// allowlist (passed again on resume), and it expires when its timeout
/// passes or its hook stops waiting.
#[test]
fn permission_briefs_answer_the_hook_and_always_extends_the_session_allowlist() {
    let dir = TempGuard::new("briefs-perm");
    let mut daemon = Daemon::in_memory().unwrap();
    let clock = Arc::new(AtomicU64::new(1_000_000));
    let now = Arc::clone(&clock);
    daemon.set_clock(Arc::new(move || now.load(Ordering::SeqCst)));
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "perm".into(),
            root: dir.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs[0].id.clone();
    let agent = AgentId("agent-p".into());
    let pane_id = PaneId("pane-attempt-p".into());
    daemon
        .journal
        .append(&Event::AgentSpawned {
            agent: Agent {
                id: agent.clone(),
                profile: "claude".into(),
                run_id: run.clone(),
                pane_id: pane_id.clone(),
            },
            pane: Pane {
                id: pane_id.clone(),
                run_id: run.clone(),
                title: "worker".into(),
                restart: Some(PaneRestart {
                    cwd: dir.to_string_lossy().into_owned(),
                    profile: AgentProfile {
                        name: "claude".into(),
                        binary: "claude".into(),
                        args: Vec::new(),
                        profile: String::new(),
                        native_session: None,
                        skip_permissions: Some(false),
                        permission_mode: None,
                        allowed_tools: Vec::new(),
                        claude_account: None,
                        claude_fork_from: None,
                    },
                    cols: 80,
                    rows: 24,
                }),
                sleeping: None,
                trust_accepted: None,
                usage_limit: None,
                account_move: None,
            },
        })
        .unwrap();
    running_attempt(&mut daemon, &run, &agent, "attempt-p");

    let first = ask_permission(&mut daemon, &run, &agent, "attempt-p");
    assert_eq!(brief(&daemon, &first).pane_id.as_ref(), Some(&pane_id));
    assert!(daemon.poll_brief_wait(&first).unwrap().is_open());
    // Not the orchestrator, not another agent: only a person.
    let by_agent = daemon
        .execute(Command::BriefAnswer {
            brief_id: first.clone(),
            answer: BriefAnswer {
                choice: Some(PERMISSION_ALWAYS.into()),
                ..Default::default()
            },
            by: None,
            by_id: Some("agent-other".into()),
        })
        .unwrap_err()
        .to_string();
    assert!(by_agent.contains("only the user"), "{by_agent}");
    // A phone gives Allow once or Deny; "Always allow" needs terminal input.
    let phone = crate::remote::Grant {
        device_id: "device-1".into(),
        allow_terminal_input: false,
    };
    let terminal = crate::remote::Grant {
        allow_terminal_input: true,
        ..phone.clone()
    };
    let from_device = |choice: &str| Command::BriefAnswer {
        brief_id: first.clone(),
        answer: BriefAnswer {
            choice: Some(choice.into()),
            ..Default::default()
        },
        by: None,
        by_id: None,
    };
    let refused = daemon
        .remote_permits(&phone, &from_device(PERMISSION_ALWAYS))
        .unwrap_err();
    assert!(refused.contains("Always allow"), "{refused}");
    for choice in [PERMISSION_ALLOW, PERMISSION_DENY] {
        assert!(daemon.remote_permits(&phone, &from_device(choice)).is_ok());
    }
    assert!(daemon
        .remote_permits(&terminal, &from_device(PERMISSION_ALWAYS))
        .is_ok());
    answer(&mut daemon, &first, PERMISSION_ALWAYS).unwrap();
    let waited = daemon.poll_brief_wait(&first).unwrap();
    assert_eq!(
        waited.answer.unwrap().choice.as_deref(),
        Some(PERMISSION_ALWAYS)
    );
    assert_eq!(waited.delivered_via, Some(BriefDelivery::Wait));
    assert!(
        !daemon
            .journal
            .messages()
            .unwrap()
            .iter()
            .any(|message| message.to == agent.0),
        "a permission answer is never typed into the session"
    );
    let profile = |daemon: &Daemon| {
        daemon
            .journal
            .panes()
            .unwrap()
            .into_iter()
            .find(|pane| pane.id == pane_id)
            .unwrap()
            .restart
            .unwrap()
            .profile
    };
    assert_eq!(profile(&daemon).allowed_tools, vec!["Bash(npm test:*)"]);
    // A resume passes the session's rules after sambl's own.
    let argv = crate::agent_cli_argv(
        AgentCli::Claude,
        crate::SessionRole::Worker,
        true,
        true,
        false,
        None,
        &profile(&daemon).allowed_tools,
        "",
        "",
        vec!["--resume".into(), "sid".into()],
    );
    assert_eq!(
        argv,
        [
            "--allowedTools",
            "Bash(sambl:*)",
            "Bash(npm test:*)",
            "--resume",
            "sid"
        ]
    );

    // Nobody answers in time: it expires and the terminal takes over.
    let timed = ask_permission(&mut daemon, &run, &agent, "attempt-p");
    for _ in 0..60 {
        clock.fetch_add(10_000, Ordering::SeqCst);
        daemon.poll_brief_wait(&timed).unwrap();
        daemon.tick_briefs().unwrap();
    }
    let expired = brief(&daemon, &timed);
    assert_eq!(expired.status, BriefStatus::Expired);
    assert_eq!(
        expired.reason.as_deref(),
        Some(briefs::PERMISSION_TIMED_OUT)
    );
    assert_eq!(
        stage_status(&daemon, &run, "attempt-p"),
        StageStatus::Running
    );

    // Its hook stopped waiting (answered in the terminal): it expires.
    let gone = ask_permission(&mut daemon, &run, &agent, "attempt-p");
    daemon.poll_brief_wait(&gone).unwrap();
    daemon.tick_briefs().unwrap();
    assert!(brief(&daemon, &gone).is_open());
    clock.fetch_add(briefs::WAIT_LEASE_MS + 1, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    let gone = brief(&daemon, &gone);
    assert_eq!(gone.status, BriefStatus::Expired);
    assert_eq!(gone.reason.as_deref(), Some(briefs::PERMISSION_HOOK_GONE));
    assert_eq!(profile(&daemon).allowed_tools.len(), 1);

    // Answered before its hook picked the answer up, then the daemon
    // restarts: the answer is still never typed into the session.
    let unpicked = ask_permission(&mut daemon, &run, &agent, "attempt-p");
    answer(&mut daemon, &unpicked, PERMISSION_ALLOW).unwrap();
    daemon.briefs = Default::default();
    daemon.tick_briefs().unwrap();
    assert!(
        !daemon
            .journal
            .messages()
            .unwrap()
            .iter()
            .any(|message| message.to == agent.0),
        "a permission answer is not typed in after a restart either"
    );
}

fn dismiss(daemon: &mut Daemon, id: &str) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::BriefDismiss {
        brief_id: id.into(),
        by: Some(BriefResponder::Device),
        by_id: Some("device-phone".into()),
    })
}

fn restore(daemon: &mut Daemon, id: &str) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::BriefRestore {
        brief_id: id.into(),
    })
}

#[test]
fn dismissing_takes_the_default_or_tells_the_agent_and_restore_reopens_it() {
    let (mut daemon, _clock, run, worker, _dir) = routed_plan("dismiss");
    let blocked = |daemon: &Daemon| stage_status(daemon, &run, "attempt-r");

    // With a default answer: the default is taken.
    let ship = ask(&mut daemon, &run, &worker, "attempt-r", "Ship?", Some("B"));
    assert_eq!(blocked(&daemon), StageStatus::Blocked);
    dismiss(&mut daemon, &ship).unwrap();
    let taken = brief(&daemon, &ship);
    assert_eq!(taken.status, BriefStatus::Answered);
    assert_eq!(taken.answered_by, Some(BriefResponder::DismissedDefault));
    assert_eq!(taken.answer.unwrap().choice.as_deref(), Some("B"));
    assert_eq!(blocked(&daemon), StageStatus::Running);

    // Without one: dismissed, the stage unblocked, the agent told.
    let rename = ask(&mut daemon, &run, &worker, "attempt-r", "Rename?", None);
    assert_eq!(blocked(&daemon), StageStatus::Blocked);
    dismiss(&mut daemon, &rename).unwrap();
    let dismissed = brief(&daemon, &rename);
    assert_eq!(dismissed.status, BriefStatus::Dismissed);
    assert_eq!(dismissed.dismissed_by, Some(BriefResponder::Device));
    assert_eq!(dismissed.dismissed_by_id.as_deref(), Some("device-phone"));
    assert_eq!(dismissed.delivered_via, Some(BriefDelivery::Session));
    assert_eq!(blocked(&daemon), StageStatus::Running);
    let told = daemon
        .journal
        .messages()
        .unwrap()
        .into_iter()
        .filter(|message| message.to == worker.0)
        .any(|message| {
            message.body.contains(
                "The user dismissed your brief 'Rename?' without answering. Continue with your best judgment",
            )
        });
    assert!(told, "the agent hears it was dismissed");
    let again = dismiss(&mut daemon, &rename).unwrap_err().to_string();
    assert!(again.contains("already dismissed"), "{again}");
    let late = answer(&mut daemon, &rename, "A").unwrap_err().to_string();
    assert!(late.contains("already dismissed"), "{late}");

    // Restore reopens it and holds the stage again; it can be answered.
    restore(&mut daemon, &rename).unwrap();
    let reopened = brief(&daemon, &rename);
    assert!(reopened.is_open() && reopened.dismissed_by.is_none());
    assert!(reopened.delivered_at.is_none());
    assert_eq!(blocked(&daemon), StageStatus::Blocked);
    assert!(restore(&mut daemon, &rename).is_err(), "not dismissed");
    answer(&mut daemon, &rename, "A").unwrap();
    assert_eq!(blocked(&daemon), StageStatus::Running);

    // Once the attempt ended, nobody is left to answer: refused.
    let keep = ask(&mut daemon, &run, &worker, "attempt-r", "Keep?", None);
    dismiss(&mut daemon, &keep).unwrap();
    daemon
        .journal
        .append(&Event::AttemptFinished {
            attempt_id: "attempt-r".into(),
            status: AttemptStatus::Failed,
            finished_at: "1".into(),
            exit_reason: None,
        })
        .unwrap();
    let refused = restore(&mut daemon, &keep).unwrap_err().to_string();
    assert!(refused.contains("attempt attempt-r ended"), "{refused}");
}

#[test]
fn a_dismissed_daemon_item_stays_hidden_until_it_changes() {
    let (mut daemon, _clock, run, _worker, _dir) = routed_plan("dismiss-item");
    let id = base_branch_attention_id(&run, "");
    let item = |branches: &[&str]| AttentionItem {
        id: id.clone(),
        label: "Choose a base branch".into(),
        run_id: Some(run.clone()),
        kind: Some(ATTENTION_BASE_BRANCH.into()),
        base_candidates: branches
            .iter()
            .map(|branch| BaseCandidate {
                branch: (*branch).into(),
                recommended: false,
                remote_only: false,
                note: String::new(),
                warning: None,
            })
            .collect(),
        ..Default::default()
    };
    let upsert = |daemon: &mut Daemon, branches: &[&str]| {
        daemon
            .journal
            .append(&Event::AttentionUpserted {
                item: item(branches),
            })
            .unwrap();
    };
    let status = |daemon: &Daemon| {
        daemon
            .journal
            .snapshot()
            .unwrap()
            .briefs
            .into_iter()
            .find(|brief| brief.id == id)
            .map(|brief| brief.status)
    };
    upsert(&mut daemon, &["main"]);
    assert_eq!(status(&daemon), Some(BriefStatus::Open));
    dismiss(&mut daemon, &id).unwrap();
    assert_eq!(status(&daemon), Some(BriefStatus::Dismissed));
    let refused = daemon
        .execute(Command::BriefAnswer {
            brief_id: id.clone(),
            answer: BriefAnswer {
                action: Some("base:main".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap_err()
        .to_string();
    assert!(refused.contains("already dismissed"), "{refused}");
    // Raised again about the same thing: still hidden.
    upsert(&mut daemon, &["main"]);
    assert_eq!(status(&daemon), Some(BriefStatus::Dismissed));
    restore(&mut daemon, &id).unwrap();
    assert_eq!(status(&daemon), Some(BriefStatus::Open));
    dismiss(&mut daemon, &id).unwrap();
    // A new candidate: it shows again.
    upsert(&mut daemon, &["main", "develop"]);
    assert_eq!(status(&daemon), Some(BriefStatus::Open));
}

#[test]
fn a_dismissed_proposed_stages_brief_comes_back_only_when_the_set_changes() {
    let (mut daemon, clock, run, _worker, _dir) = routed_plan("dismiss-proposed");
    let propose = |daemon: &mut Daemon, title: &str| {
        daemon
            .execute(Command::PlanAddStage {
                run_id: run.clone(),
                stage_kind: StageKind::Implementor,
                title: title.into(),
                spec: String::new(),
                after: None,
                as_proposed: true,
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
    };
    let open = |daemon: &Daemon| {
        daemon
            .journal
            .open_briefs()
            .unwrap()
            .into_iter()
            .filter(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_PROPOSED_STAGES))
            .collect::<Vec<_>>()
    };
    let settle = |daemon: &mut Daemon| {
        daemon.tick_briefs().unwrap();
        clock.fetch_add(20_000, Ordering::SeqCst);
        daemon.tick_briefs().unwrap();
    };
    propose(&mut daemon, "Schema");
    settle(&mut daemon);
    let first = open(&daemon);
    assert_eq!(first.len(), 1);
    dismiss(&mut daemon, &first[0].id).unwrap();
    settle(&mut daemon);
    settle(&mut daemon);
    assert!(open(&daemon).is_empty(), "the same set stays dismissed");
    let stages = daemon.journal.stages_of_run(&run).unwrap();
    assert!(
        stages
            .iter()
            .any(|stage| stage.title == "Schema" && !stage.accepted),
        "nothing accepted or removed"
    );
    propose(&mut daemon, "API");
    settle(&mut daemon);
    settle(&mut daemon);
    let second = open(&daemon);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].title, "Accept 2 proposed stages?");
}

fn item(daemon: &mut Daemon, id: &str, run: &RunId, kind: &str) {
    daemon
        .journal
        .append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: id.into(),
                label: kind.into(),
                run_id: Some(run.clone()),
                kind: Some(kind.into()),
                ..Default::default()
            },
        })
        .unwrap();
}

fn item_ids(daemon: &Daemon) -> Vec<String> {
    daemon
        .journal
        .attention()
        .unwrap()
        .into_iter()
        .map(|item| item.id)
        .collect()
}

/// An agent journaled in its own pane (no process).
fn spawned(daemon: &mut Daemon, run: &RunId, agent: &str, pane: &str) -> AgentId {
    let pane: Pane = serde_json::from_value(serde_json::json!({
        "id": pane, "run_id": run.0, "title": agent,
    }))
    .unwrap();
    daemon
        .journal
        .append(&Event::AgentSpawned {
            agent: Agent {
                id: AgentId(agent.into()),
                profile: "claude".into(),
                run_id: run.clone(),
                pane_id: pane.id.clone(),
            },
            pane,
        })
        .unwrap();
    AgentId(agent.into())
}

fn closed_why(daemon: &Daemon, id: &str) -> (BriefStatus, Option<String>) {
    let brief = brief(daemon, id);
    (brief.status, brief.reason)
}

#[test]
fn archiving_a_plan_or_closing_a_pane_closes_their_briefs() {
    let (mut daemon, _clock, run, worker, _dir) = routed_plan("asker-gone");
    let orchestrator = AgentId("agent-orch".into());
    let side = spawned(&mut daemon, &run, "agent-side", "pane-side");
    let to_user = Some(BriefTarget::User);
    let mine = raise(&mut daemon, &run, &orchestrator, None, to_user, None, false);
    let asked = raise(
        &mut daemon,
        &run,
        &worker,
        Some("attempt-r"),
        None,
        None,
        false,
    );
    let side_brief = raise(&mut daemon, &run, &side, None, to_user, None, false);
    let stage = daemon
        .journal
        .stage(&run, &StageId("stage-attempt-r".into()))
        .unwrap()
        .unwrap();
    daemon
        .raise_done_report(&run, &stage, AttemptStatus::Succeeded, "Added the cache.")
        .unwrap();
    let report = daemon.journal.open_briefs().unwrap().pop().unwrap();
    assert_eq!(report.kind.as_deref(), Some(BRIEF_KIND_DONE_REPORT));
    let base = base_branch_attention_id(&run, "");
    item(&mut daemon, &base, &run, ATTENTION_BASE_BRANCH);
    let waiting = waiting_attention_id(&orchestrator);
    item(&mut daemon, &waiting, &run, ATTENTION_WAITING);
    let messages = "messages-waiting-pane-orch";
    item(&mut daemon, messages, &run, ATTENTION_MESSAGES_WAITING);

    // The user closes a pane: its briefs close, the rest stay.
    daemon
        .execute(Command::PaneClose {
            pane_id: PaneId("pane-side".into()),
        })
        .unwrap();
    assert_eq!(
        closed_why(&daemon, &side_brief.id),
        (BriefStatus::Expired, Some("its pane was closed".into()))
    );
    assert!(brief(&daemon, &mine.id).is_open());

    // Archived: every brief of the plan closes, the daemon's own too, and
    // so do the items of what it waits on. Messages for its sleeping panes
    // still wait.
    daemon
        .execute(Command::RunSetArchived {
            run_id: run.clone(),
            archived: true,
        })
        .unwrap();
    for id in [&mine.id, &asked.id, &report.id] {
        assert_eq!(
            closed_why(&daemon, id),
            (BriefStatus::Expired, Some("the plan was archived".into())),
            "{id}"
        );
    }
    let left = item_ids(&daemon);
    assert!(
        !left.contains(&base) && !left.contains(&waiting),
        "{left:?}"
    );
    assert!(left.iter().any(|id| id == messages), "{left:?}");

    // Restoring reopens nothing.
    daemon
        .execute(Command::RunSetArchived {
            run_id: run.clone(),
            archived: false,
        })
        .unwrap();
    assert_eq!(brief(&daemon, &mine.id).status, BriefStatus::Expired);
}

#[test]
fn a_restart_keeps_open_briefs_and_sweeps_those_of_archived_plans_and_closed_panes() {
    let dir = TempGuard::unique("briefs-restart-sweep");
    let path = dir.join("journal.db");
    let to_user = Some(BriefTarget::User);
    let (live, archived, closed, old_run) = {
        let mut daemon = Daemon::open(&path).unwrap();
        let plan = |daemon: &mut Daemon, name: &str| {
            let root = dir.join(name);
            std::fs::create_dir_all(&root).unwrap();
            daemon
                .execute(Command::RunCreate {
                    by: None,
                    name: name.into(),
                    root: root.to_string_lossy().into_owned(),
                    base_branches: Vec::new(),
                    parent: None,
                    waits: Vec::new(),
                    workspace_name: None,
                    testing: Default::default(),
                })
                .unwrap();
            daemon
                .snapshot()
                .unwrap()
                .runs
                .into_iter()
                .find(|run| run.title == name)
                .unwrap()
                .id
        };
        let live_run = plan(&mut daemon, "live");
        let old_run = plan(&mut daemon, "old");
        let a = spawned(&mut daemon, &live_run, "agent-a", "pane-a");
        let b = spawned(&mut daemon, &old_run, "agent-b", "pane-b");
        let c = spawned(&mut daemon, &live_run, "agent-c", "pane-c");
        let live = raise(&mut daemon, &live_run, &a, None, to_user, None, false).id;
        let archived = raise(&mut daemon, &old_run, &b, None, to_user, None, false).id;
        let closed = raise(&mut daemon, &live_run, &c, None, to_user, None, false).id;
        // What an older daemon left: an archived plan and a closed pane
        // with open briefs, and the plan's base-branch item.
        daemon
            .journal
            .append(&Event::RunArchived {
                run_id: old_run.clone(),
                archived: true,
            })
            .unwrap();
        daemon
            .journal
            .append(&Event::PaneClosed {
                pane_id: PaneId("pane-c".into()),
            })
            .unwrap();
        let base = base_branch_attention_id(&old_run, "");
        item(&mut daemon, &base, &old_run, ATTENTION_BASE_BRANCH);
        (live, archived, closed, old_run)
    };
    let daemon = Daemon::open(&path).unwrap();
    assert!(brief(&daemon, &live).is_open(), "its pane is still there");
    assert_eq!(
        closed_why(&daemon, &archived),
        (BriefStatus::Expired, Some("the plan was archived".into()))
    );
    assert_eq!(
        closed_why(&daemon, &closed),
        (BriefStatus::Expired, Some("its pane was closed".into()))
    );
    assert!(!item_ids(&daemon).contains(&base_branch_attention_id(&old_run, "")));
    drop(daemon);
}

#[test]
fn the_knowledge_proposals_brief_is_soon_and_stays_with_its_workspace() {
    let (mut daemon, clock, run, _worker, _dir) = routed_plan("knowledge-soon");
    daemon
        .execute(Command::KnowledgePropose {
            run_id: run.clone(),
            agent_id: None,
            attempt_id: None,
            target: None,
            retire: false,
            section: KnowledgeSection::Environment,
            title: "Scratch goes in SAMBL_SCRATCH_DIR".into(),
            body: "Never in the temp folder itself.".into(),
            paths: Vec::new(),
            repos: Vec::new(),
            risky: None,
            test_commands: None,
            reason: "Found by hand".into(),
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    daemon.tick_briefs().unwrap();
    clock.fetch_add(20_000, Ordering::SeqCst);
    daemon.tick_briefs().unwrap();
    let knowledge = daemon
        .journal
        .open_briefs()
        .unwrap()
        .into_iter()
        .find(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_KNOWLEDGE))
        .expect("the knowledge brief");
    assert_eq!(knowledge.title, "Accept 1 workspace knowledge proposal?");
    assert_eq!(knowledge.urgency, BriefUrgency::Soon);

    // It is the workspace's: archiving the plan it names leaves it open.
    daemon
        .execute(Command::RunSetArchived {
            run_id: run,
            archived: true,
        })
        .unwrap();
    assert!(brief(&daemon, &knowledge.id).is_open());
}

fn propose_knowledge(daemon: &mut Daemon, run: &RunId, title: &str) -> KnowledgeProposalId {
    daemon
        .execute(Command::KnowledgePropose {
            run_id: run.clone(),
            agent_id: None,
            attempt_id: None,
            target: None,
            retire: false,
            section: KnowledgeSection::Environment,
            title: title.into(),
            body: format!("{title}, verified by hand."),
            paths: Vec::new(),
            repos: Vec::new(),
            risky: None,
            test_commands: None,
            reason: "Found by hand".into(),
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    daemon
        .journal
        .knowledge_proposals(true)
        .unwrap()
        .into_iter()
        .find(|proposal| proposal.title == title)
        .unwrap()
        .id
}

/// The pending proposals are read again only after a proposal event: one
/// made or resolved after the first round still changes the brief.
#[test]
fn the_knowledge_brief_follows_proposals_made_and_resolved_after_its_first_round() {
    let (mut daemon, clock, run, _worker, _dir) = routed_plan("knowledge-follows");
    let knowledge = |daemon: &Daemon| {
        daemon
            .journal
            .open_briefs()
            .unwrap()
            .into_iter()
            .filter(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_KNOWLEDGE))
            .map(|brief| brief.title)
            .collect::<Vec<_>>()
    };
    let settle = |daemon: &mut Daemon| {
        for _ in 0..2 {
            clock.fetch_add(20_000, Ordering::SeqCst);
            daemon.tick_briefs().unwrap();
        }
    };
    settle(&mut daemon);
    assert!(knowledge(&daemon).is_empty());
    let first = propose_knowledge(&mut daemon, &run, "Scratch goes in SAMBL_SCRATCH_DIR");
    settle(&mut daemon);
    assert_eq!(
        knowledge(&daemon),
        ["Accept 1 workspace knowledge proposal?"]
    );
    let second = propose_knowledge(&mut daemon, &run, "Builds go in their own target dir");
    settle(&mut daemon);
    assert_eq!(
        knowledge(&daemon),
        ["Accept 2 workspace knowledge proposals?"]
    );
    for proposal_id in [first, second] {
        daemon
            .execute(Command::KnowledgeResolve {
                proposal_id,
                accept: false,
                by: None,
                edit: None,
                note: None,
            })
            .unwrap();
    }
    settle(&mut daemon);
    assert!(knowledge(&daemon).is_empty(), "nothing left to decide");
}

/// A tick with hundreds of open briefs and thousands of closed ones reads
/// every brief once (the first sync), then only what changed: no lookup per
/// brief, no decoding of every brief ever made each round (about 1 s of
/// every 5 s under the lock on 2026-11-24).
#[test]
fn tick_briefs_with_many_briefs_stays_within_its_budget() {
    let (mut daemon, clock, run, worker, _dir) = routed_plan("many-briefs");
    // A proposed stage: each sync looks back for its dismissed brief.
    daemon
        .execute(Command::PlanAddStage {
            run_id: run.clone(),
            stage_kind: StageKind::Implementor,
            title: "Proposed".into(),
            spec: String::new(),
            after: None,
            as_proposed: true,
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
    let template = raise(
        &mut daemon,
        &run,
        &worker,
        Some("attempt-r"),
        Some(BriefTarget::User),
        None,
        false,
    );
    let mut events = Vec::new();
    for n in 0..300 {
        let mut brief = template.clone();
        brief.id = format!("brief-open-{n}");
        events.push(Event::BriefCreated {
            brief: Box::new(brief),
        });
    }
    for n in 0..4_000 {
        let mut brief = template.clone();
        brief.id = format!("brief-old-{n}");
        brief.from = BRIEF_FROM_DAEMON.into();
        brief.attempt_id = None;
        brief.kind = Some(BRIEF_KIND_DONE_REPORT.into());
        brief.blocks.push(BriefBlock::Markdown {
            text: "a done report line\n".repeat(150),
        });
        events.push(Event::BriefCreated {
            brief: Box::new(brief),
        });
        events.push(Event::BriefWithdrawn {
            brief_id: format!("brief-old-{n}"),
            reason: None,
            at: "1".into(),
        });
    }
    daemon.journal.append_all(&events).unwrap();
    daemon.tick_briefs().unwrap();
    let mut ticks = Vec::new();
    for n in 0..4 {
        // Something journaled and the 5-s sync due: a full round each time.
        dismiss(&mut daemon, &format!("brief-open-{n}")).unwrap();
        clock.fetch_add(5_001, Ordering::SeqCst);
        let started = std::time::Instant::now();
        daemon.tick_briefs().unwrap();
        ticks.push(started.elapsed());
    }
    println!(
        "ticks {ticks:?}, the last: {}",
        crate::briefs::laps_text(&daemon.briefs.last_tick)
    );
    assert_eq!(daemon.brief_log_loads(), 1, "every brief read once");
    let open = daemon.journal.open_briefs().unwrap();
    let asked = open.iter().filter(|brief| brief.from == worker.0).count();
    assert_eq!(asked, 297, "four of 301 dismissed");
    let quickest = ticks.iter().min().unwrap();
    // A debug build takes 25-50 ms; reading every brief each round, 0.4 s.
    assert!(
        *quickest < std::time::Duration::from_millis(150),
        "{ticks:?}: {}",
        crate::briefs::laps_text(&daemon.briefs.last_tick)
    );
}

/// A PC asleep through a brief's timeout or a waiting CLI's lease: nobody
/// could answer meanwhile (phones reach briefs through this daemon), so the
/// first round after the wake neither applies the default nor drops a
/// permission prompt to the terminal. The awake-time limits still fire.
#[test]
fn a_sleep_through_brief_timeouts_and_wait_leases_fires_none_on_waking() {
    let dir = TempGuard::new("briefs-resume");
    let mut daemon = Daemon::in_memory().unwrap();
    let clock = Arc::new(AtomicU64::new(1_000_000));
    let now = Arc::clone(&clock);
    daemon.set_clock(Arc::new(move || now.load(Ordering::SeqCst)));
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "briefs".into(),
            root: dir.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs[0].id.clone();
    let agent = AgentId("agent-r".into());
    running_attempt(&mut daemon, &run, &agent, "attempt-r");
    let sleep_hours = |daemon: &mut Daemon, hours: u64| {
        clock.fetch_add(hours * 3_600_000, Ordering::SeqCst);
        daemon.note_clock_gap();
    };
    let step = |ms: u64| {
        clock.fetch_add(ms, Ordering::SeqCst);
    };

    // A 60 s timeout with a default answer, asleep three hours at 30 s.
    let timed = ask(&mut daemon, &run, &agent, "attempt-r", "Ship?", Some("B"));
    step(30_000);
    daemon.tick_briefs().unwrap();
    sleep_hours(&mut daemon, 3);
    daemon.tick_briefs().unwrap();
    assert!(brief(&daemon, &timed).is_open(), "no default on waking");
    step(59_000);
    daemon.tick_briefs().unwrap();
    assert!(brief(&daemon, &timed).is_open());
    step(1_000);
    daemon.tick_briefs().unwrap();
    assert_eq!(
        brief(&daemon, &timed).answered_by,
        Some(BriefResponder::Timeout),
        "60 s awake after the wake"
    );

    // A permission hook waiting when the PC slept keeps its brief.
    let held = ask_permission(&mut daemon, &run, &agent, "attempt-r");
    daemon.poll_brief_wait(&held).unwrap();
    daemon.tick_briefs().unwrap();
    step(5_000);
    sleep_hours(&mut daemon, 3);
    daemon.tick_briefs().unwrap();
    assert!(
        brief(&daemon, &held).is_open(),
        "the lease outlives a sleep"
    );
    step(briefs::WAIT_LEASE_MS);
    daemon.tick_briefs().unwrap();
    let gone = brief(&daemon, &held);
    assert_eq!(gone.reason.as_deref(), Some(briefs::PERMISSION_HOOK_GONE));

    // Its 600 s timeout counts awake time only.
    let waited = ask_permission(&mut daemon, &run, &agent, "attempt-r");
    let wait_round = |daemon: &mut Daemon| {
        step(10_000);
        daemon.poll_brief_wait(&waited).unwrap();
        daemon.tick_briefs().unwrap();
    };
    for _ in 0..30 {
        wait_round(&mut daemon);
    }
    sleep_hours(&mut daemon, 3);
    daemon.poll_brief_wait(&waited).unwrap();
    daemon.tick_briefs().unwrap();
    assert!(brief(&daemon, &waited).is_open(), "no timeout on waking");
    for _ in 0..59 {
        wait_round(&mut daemon);
    }
    assert!(brief(&daemon, &waited).is_open());
    wait_round(&mut daemon);
    let expired = brief(&daemon, &waited);
    assert_eq!(expired.status, BriefStatus::Expired);
    assert_eq!(
        expired.reason.as_deref(),
        Some(briefs::PERMISSION_TIMED_OUT)
    );
}

/// A PC asleep through an orchestrator's window to answer: its pane slept
/// too, so the first round after the wake hands nothing routed to it to the
/// user (a brief, a waiting worker, a worker's knowledge proposal). The
/// window, counted again from the wake, still does.
#[test]
fn a_sleep_through_the_orchestrator_window_escalates_nothing_on_waking() {
    let (mut daemon, clock, run, worker, _dir) = routed_plan("escalate-resume");
    // Near the wall clock: proposals are stamped with it.
    clock.store(Daemon::now_millis(), Ordering::SeqCst);
    let routed = raise(
        &mut daemon,
        &run,
        &worker,
        Some("attempt-r"),
        None,
        None,
        false,
    );
    let mut item = AttentionItem {
        id: "waiting-agent-w".into(),
        label: "Should I drop the old table?".into(),
        run_id: Some(run.clone()),
        kind: Some(ATTENTION_WAITING.into()),
        attempt_id: Some("attempt-r".into()),
        agent_id: Some(worker.clone()),
        waiting: Some(WaitingTone::Question),
        ..Default::default()
    };
    daemon
        .route_attention(&mut item, crate::briefs::orchestrator_brief_text, true)
        .unwrap();
    daemon
        .journal
        .append(&Event::AttentionUpserted { item })
        .unwrap();
    daemon
        .execute(Command::KnowledgePropose {
            run_id: run.clone(),
            agent_id: Some(worker.clone()),
            attempt_id: Some("attempt-r".into()),
            target: None,
            retire: false,
            section: KnowledgeSection::Environment,
            title: "Scratch goes in SAMBL_SCRATCH_DIR".into(),
            body: "Never in the temp folder itself.".into(),
            paths: Vec::new(),
            repos: Vec::new(),
            risky: None,
            test_commands: None,
            reason: "Found by hand".into(),
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    let to_user = |daemon: &Daemon| {
        let snapshot = daemon.snapshot().unwrap();
        let to = |id: &str| {
            snapshot
                .briefs
                .iter()
                .find(|brief| brief.id == id)
                .map(|brief| brief.to)
        };
        let knowledge = snapshot
            .briefs
            .iter()
            .any(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_KNOWLEDGE) && brief.is_open());
        (
            to(&routed.id) == Some(BriefTarget::User),
            to("waiting-agent-w") == Some(BriefTarget::User),
            knowledge,
        )
    };
    let step = |daemon: &mut Daemon, ms: u64| {
        clock.fetch_add(ms, Ordering::SeqCst);
        daemon.tick_briefs().unwrap();
    };
    step(&mut daemon, 60_000);
    assert_eq!(to_user(&daemon), (false, false, false));
    // Three hours asleep, a minute into the three-minute window.
    clock.fetch_add(3 * 3_600_000, Ordering::SeqCst);
    daemon.note_clock_gap();
    daemon.tick_briefs().unwrap();
    assert_eq!(to_user(&daemon), (false, false, false), "on waking");
    step(&mut daemon, 20_000);
    step(&mut daemon, 159_000);
    assert_eq!(to_user(&daemon), (false, false, false), "within the window");
    // The whole window awake after the wake: all go to the user.
    step(&mut daemon, 1_000);
    // The knowledge list syncs every 5 s and settles 15 s before it shows.
    step(&mut daemon, 20_000);
    step(&mut daemon, 20_000);
    assert_eq!(to_user(&daemon), (true, true, true), "after the window");
}
