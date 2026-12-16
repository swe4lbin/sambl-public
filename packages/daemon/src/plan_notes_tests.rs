//! Plan notes (`plan_notes`): in the worker brief and the orchestrator
//! prompt (and not when empty), a subplan's inherited parent notes, who may
//! change them, and the one change message each live session gets. Never a
//! real agent: plans are manual; live sessions are long-lived shell
//! processes whose typed input is recorded.

use crate::*;

/// An empty plan root of its own under `%TEMP%`, removed when dropped.
struct Root(sambl_natives::scratch::TempGuard);

impl Root {
    fn new(tag: &str) -> Self {
        Self(sambl_natives::scratch::TempGuard::unique(&format!(
            "plan-notes-{tag}"
        )))
    }
}

/// A manual plan (a subplan of `parent` if given) titled `title`.
fn plan(daemon: &mut Daemon, root: &Root, title: &str, parent: Option<&RunId>) -> RunId {
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: parent.cloned(),
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: title.into(),
            root: root.0.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = daemon
        .snapshot()
        .unwrap()
        .runs
        .into_iter()
        .find(|run| run.title == title)
        .unwrap();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..run.settings
            },
        })
        .unwrap();
    run.id
}

/// One stage of `run_id` with its created attempt; nothing is launched.
fn stage_with_attempt(daemon: &mut Daemon, run_id: &RunId, spec: &str) -> (Stage, StageAttempt) {
    daemon
        .execute(Command::PlanAddStage {
            run_id: run_id.clone(),
            stage_kind: StageKind::Implementor,
            title: "work".into(),
            spec: spec.into(),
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
    let run = daemon.run_by_id(run_id).unwrap();
    let stage = daemon
        .stage_for_run(run_id, run.pipeline.stages.last().unwrap())
        .unwrap();
    daemon.ensure_attempt(run_id, &stage.id, None).unwrap();
    let attempt = daemon.active_attempt(run_id, &stage.id).unwrap().unwrap();
    (stage, attempt)
}

fn set_notes(daemon: &mut Daemon, run_id: &RunId, notes: &str, by: Option<&str>) -> Vec<u64> {
    daemon
        .execute(Command::RunSetNotes {
            run_id: run_id.clone(),
            notes: notes.into(),
            by: by.map(String::from),
        })
        .unwrap()
}

fn refusal(daemon: &mut Daemon, run_id: &RunId, notes: &str, by: Option<&str>) -> String {
    match daemon.execute(Command::RunSetNotes {
        run_id: run_id.clone(),
        notes: notes.into(),
        by: by.map(String::from),
    }) {
        Err(DaemonError::Rejected(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn orchestrator_prompt(daemon: &Daemon, run_id: &RunId) -> String {
    let snapshot = daemon.snapshot().unwrap();
    let run = family::find_run(&snapshot.runs, run_id).unwrap();
    orchestrator_context_prompt(
        &run.id,
        &run.title,
        &run.root,
        run.settings.clone(),
        &daemon.plan_context(&snapshot, run),
    )
}

fn notes_messages(daemon: &Daemon) -> Vec<OrchestrationMessage> {
    daemon
        .journal
        .messages()
        .unwrap()
        .into_iter()
        .filter(|message| message.message_type == "plan_notes")
        .collect()
}

#[test]
fn notes_sit_between_the_spec_and_the_testing_section() {
    let root = Root::new("brief");
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = plan(&mut daemon, &root, "notes", None);
    let (stage, attempt) = stage_with_attempt(&mut daemon, &run_id, "Add the store.");

    // Nothing when empty, in the brief and in the orchestrator prompt.
    let brief = daemon.worker_brief(&attempt, &stage).unwrap();
    assert!(!brief.contains("Plan notes"), "{brief}");
    let prompt = orchestrator_prompt(&daemon, &run_id);
    assert!(!prompt.contains("Plan notes (standing"), "{prompt}");
    // The orchestrator is told to use them either way.
    assert!(
        prompt.contains(&format!(
            "`sambl plan notes --run {} --set '...'`",
            run_id.0
        )) && prompt.contains("instead of repeating them in each stage spec"),
        "{prompt}"
    );

    set_notes(
        &mut daemon,
        &run_id,
        "  - Do not edit term-bind.ts.\n- Never touch the live :4499 daemon.\n\n",
        None,
    );
    let run = daemon.run_by_id(&run_id).unwrap();
    assert_eq!(
        run.notes,
        "- Do not edit term-bind.ts.\n- Never touch the live :4499 daemon."
    );
    let brief = daemon.worker_brief(&attempt, &stage).unwrap();
    let section = "Plan notes (standing instructions for every worker of this plan, set by the user or the plan's orchestrator):\n- Do not edit term-bind.ts.\n- Never touch the live :4499 daemon.\nOrder of precedence: the stage specification, then these plan notes, then workspace knowledge; on testing, the generated testing section wins.\n";
    assert!(brief.contains(section), "{brief}");
    let spec_at = brief
        .find("Acceptance specification: Add the store.")
        .unwrap();
    let notes_at = brief.find("Plan notes (standing").unwrap();
    let testing_at = brief.find("TESTING FOR THIS STAGE").unwrap();
    let knowledge_at = brief.find(knowledge::WORKER_PROPOSE_LINE).unwrap();
    assert!(spec_at < notes_at && notes_at < testing_at && testing_at < knowledge_at);

    let prompt = orchestrator_prompt(&daemon, &run_id);
    assert!(prompt.contains(section), "{prompt}");
    assert!(prompt.find(section).unwrap() < prompt.find("Testing levels:").unwrap());

    // Clearing removes the section again.
    set_notes(&mut daemon, &run_id, "", None);
    assert!(daemon.run_by_id(&run_id).unwrap().notes.is_empty());
    let brief = daemon.worker_brief(&attempt, &stage).unwrap();
    assert!(!brief.contains("Plan notes"), "{brief}");
    assert!(!orchestrator_prompt(&daemon, &run_id).contains("Plan notes (standing"));
}

#[test]
fn subplans_get_their_parent_notes_as_a_separate_part() {
    let root = Root::new("subplan");
    let mut daemon = Daemon::in_memory().unwrap();
    let parent = plan(&mut daemon, &root, "parent", None);
    let child = plan(&mut daemon, &root, "child", Some(&parent));
    let (child_stage, child_attempt) = stage_with_attempt(&mut daemon, &child, "Child work.");
    let (parent_stage, parent_attempt) = stage_with_attempt(&mut daemon, &parent, "Parent work.");

    set_notes(
        &mut daemon,
        &parent,
        "Never touch the live :4499 daemon.",
        None,
    );
    let inherited = format!(
        "From parent plan 'parent' ({}):\nNever touch the live :4499 daemon.\n",
        parent.0
    );
    // Only the parent's part while the subplan has none of its own.
    let brief = daemon.worker_brief(&child_attempt, &child_stage).unwrap();
    assert!(
        brief.contains(&format!(
            "set by the user or the plan's orchestrator):\n{inherited}Order of precedence"
        )),
        "{brief}"
    );

    set_notes(&mut daemon, &child, "Use the fake agent bins.", None);
    let brief = daemon.worker_brief(&child_attempt, &child_stage).unwrap();
    assert!(
        brief.contains(&format!(
            "set by the user or the plan's orchestrator):\nUse the fake agent bins.\n{inherited}Order of precedence"
        )),
        "{brief}"
    );
    assert!(orchestrator_prompt(&daemon, &child).contains(&inherited));
    // The subplan's own notes never flow up.
    let brief = daemon.worker_brief(&parent_attempt, &parent_stage).unwrap();
    assert!(brief.contains("Never touch the live :4499 daemon."));
    assert!(!brief.contains("fake agent bins") && !brief.contains("From parent plan"));
    assert!(!orchestrator_prompt(&daemon, &parent).contains("fake agent bins"));

    // A parent change is announced to the subplan too, as the subplan sees it.
    set_notes(&mut daemon, &parent, "Isolated daemons only.", None);
    let to_child: Vec<_> = notes_messages(&daemon)
        .into_iter()
        .filter(|message| message.run_id == child && message.to == "orchestrator")
        .collect();
    let last = to_child.last().unwrap();
    assert!(
        last.body.starts_with(&format!(
            "The notes of 'parent' ({}), the parent plan of 'child' ({}), were changed by user.",
            parent.0, child.0
        )) && last
            .body
            .contains("Use the fake agent bins.\nFrom parent plan 'parent'")
            && last.body.contains("Isolated daemons only."),
        "{}",
        last.body
    );
}

#[test]
fn notes_changes_are_refused_for_workers_secrets_sessions_and_oversize() {
    let root = Root::new("refused");
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = plan(&mut daemon, &root, "refused", None);
    let (_, attempt) = stage_with_attempt(&mut daemon, &run_id, "");
    daemon
        .journal
        .append(&Event::AttemptStarted {
            attempt_id: attempt.id.clone(),
            agent_id: Some(AgentId("agent-worker".into())),
            started_at: "1".into(),
            test_level: daemon.attempt_test_level(&run_id, &attempt.stage_id),
        })
        .unwrap();

    let message = refusal(&mut daemon, &run_id, "rule", Some("agent-worker"));
    assert!(
        message.contains("workers cannot change plan notes"),
        "{message}"
    );
    let message = refusal(
        &mut daemon,
        &run_id,
        "token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        None,
    );
    assert!(message.contains("contain a secret"), "{message}");
    let message = refusal(&mut daemon, &run_id, &"x".repeat(20_001), None);
    assert!(message.contains("the limit is 20000"), "{message}");
    let message = refusal(&mut daemon, &RunId("run-404".into()), "rule", None);
    assert!(message.contains("unknown run"), "{message}");
    let session = Run {
        id: RunId("session-1".into()),
        kind: RunKind::Session,
        ..daemon.run_by_id(&run_id).unwrap()
    };
    daemon
        .journal
        .append(&Event::SessionCreated { run: session })
        .unwrap();
    let message = refusal(&mut daemon, &RunId("session-1".into()), "rule", None);
    assert!(message.contains("only plans have notes"), "{message}");
    assert!(daemon.run_by_id(&run_id).unwrap().notes.is_empty());

    // An orchestrator (any other agent) may.
    set_notes(&mut daemon, &run_id, "rule", Some("agent-orchestrator"));
    assert_eq!(daemon.run_by_id(&run_id).unwrap().notes, "rule");
    // The same text again journals nothing.
    assert!(set_notes(&mut daemon, &run_id, " rule\n", None).is_empty());
}

/// About 60 s of ping: PowerShell's start alone costs about 2 s of CPU.
#[cfg(windows)]
fn long_lived() -> (&'static str, Vec<String>) {
    (
        "cmd",
        ["/d", "/c", "ping -n 61 127.0.0.1 >nul"]
            .map(String::from)
            .to_vec(),
    )
}

#[cfg(not(windows))]
fn long_lived() -> (&'static str, Vec<String>) {
    ("/bin/sleep", vec!["60".into()])
}

/// Records what the daemon types into a session; holds the real writer,
/// since closing ConPTY input ends the session.
#[derive(Clone, Default)]
struct Typed(
    Arc<Mutex<Vec<u8>>>,
    Arc<Mutex<Option<Box<dyn std::io::Write + Send>>>>,
);

impl std::io::Write for Typed {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Typed {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Launch a long-lived session in `run_id` (a worker of `attempt`, else an
/// orchestrator) and record its input.
fn live_session(
    daemon: &mut Daemon,
    run_id: &RunId,
    pane: &str,
    attempt: Option<&str>,
) -> (AgentId, Typed) {
    let (binary, args) = long_lived();
    let title = if attempt.is_some() {
        "worker · work"
    } else {
        "orchestrator"
    };
    daemon
        .spawn_session(
            run_id.clone(),
            PaneId(pane.into()),
            title.into(),
            AgentProfile {
                name: title.into(),
                binary: binary.into(),
                args: args.clone(),
                profile: String::new(),
                native_session: None,
                allowed_tools: Vec::new(),
                skip_permissions: None,
                permission_mode: None,
                claude_account: None,
                claude_fork_from: None,
            },
            binary.into(),
            args,
            String::new(),
            80,
            24,
            false,
            attempt.map(String::from),
        )
        .unwrap();
    let agent = daemon
        .snapshot()
        .unwrap()
        .agents
        .into_iter()
        .find(|agent| agent.pane_id.0 == pane)
        .unwrap()
        .id;
    let typed = Typed::default();
    let real = std::mem::replace(
        &mut *daemon.ptys[&agent.0].write.lock().unwrap(),
        Box::new(typed.clone()),
    );
    *typed.1.lock().unwrap() = Some(real);
    (agent, typed)
}

#[test]
fn a_notes_change_reaches_each_live_session_once() {
    let root = Root::new("delivery");
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = plan(&mut daemon, &root, "delivery", None);
    let (_, attempt) = stage_with_attempt(&mut daemon, &run_id, "");
    let (orchestrator, orchestrator_typed) =
        live_session(&mut daemon, &run_id, "pane-orchestrator", None);
    let (worker, worker_typed) =
        live_session(&mut daemon, &run_id, "pane-worker", Some(&attempt.id));
    assert_eq!(
        daemon
            .journal
            .attempt(&attempt.id)
            .unwrap()
            .unwrap()
            .agent_id,
        Some(worker.clone())
    );

    set_notes(&mut daemon, &run_id, "Do not edit term-bind.ts.", None);
    let worker_text = worker_typed.text();
    assert_eq!(
        worker_text.matches("[Sambl message").count(),
        1,
        "{worker_text}"
    );
    assert!(
        worker_text.contains("plan_notes from daemon")
            && worker_text.contains(&format!(
                "The plan notes of 'delivery' ({}) were changed by user.",
                run_id.0
            ))
            && worker_text.contains(&format!("`sambl plan notes --run {}`", run_id.0))
            && worker_text.contains("Do not edit term-bind.ts."),
        "{worker_text}"
    );
    let orchestrator_text = orchestrator_typed.text();
    assert_eq!(
        orchestrator_text.matches("[Sambl message").count(),
        1,
        "{orchestrator_text}"
    );
    assert!(orchestrator_text.contains("Do not edit term-bind.ts."));
    let messages = notes_messages(&daemon);
    assert_eq!(messages.len(), 2);
    let to_worker = messages
        .iter()
        .find(|message| message.to == worker.0)
        .unwrap();
    assert_eq!(to_worker.attempt_id.as_deref(), Some(attempt.id.as_str()));

    // No change, no message.
    set_notes(&mut daemon, &run_id, "Do not edit term-bind.ts.", None);
    assert_eq!(worker_typed.text().matches("[Sambl message").count(), 1);
    assert_eq!(notes_messages(&daemon).len(), 2);

    // The orchestrator's own change reaches the worker, not the orchestrator.
    set_notes(&mut daemon, &run_id, "", Some(&orchestrator.0));
    let worker_text = worker_typed.text();
    assert_eq!(
        worker_text.matches("[Sambl message").count(),
        2,
        "{worker_text}"
    );
    assert!(
        worker_text.contains("Plan notes cleared")
            && worker_text.contains(&format!("were changed by {}.", orchestrator.0)),
        "{worker_text}"
    );
    assert_eq!(
        orchestrator_typed.text().matches("[Sambl message").count(),
        1
    );
    assert_eq!(notes_messages(&daemon).len(), 3);
}
