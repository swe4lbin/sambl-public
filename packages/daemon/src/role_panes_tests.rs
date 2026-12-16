//! Role panes, routing, permissions and the loop guard (ADR-008 sections
//! 2, 4, 5 and 7), against a file-backed journal, the test fake agents and
//! an injectable clock. Never a real agent.

use crate::role_panes::*;
use crate::*;
use sambl_natives::scratch::TempGuard;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const START: u64 = 1_800_000_000_000;
pub(crate) const MINUTE: u64 = 60_000;

pub(crate) struct Fixture {
    pub(crate) daemon: Daemon,
    pub(crate) clock: Arc<AtomicU64>,
    pub(crate) plan: RunId,
    pub(crate) workspace: String,
    /// Removed last, after the daemon closed its journal.
    _dir: TempGuard,
}

fn tuning() -> sleep::WakeTuning {
    sleep::WakeTuning {
        concurrency: 2,
        stagger_ms: 0,
        ready_box_ms: 200,
        ready_quiet_ms: 500,
        ready_min_ms: 0,
        ready_timeout_ms: 5_000,
        delivery_gap_ms: 100,
        confirm_submit_ms: 50,
        submit_seen_grace_ms: 200,
        turn_end_settle_ms: 100,
        hold_attention_ms: MINUTE,
        auto_resume_ms: 3 * MINUTE,
        idle_check_ms: 0,
        mid_turn_ms: MINUTE,
        screen_save_ms: 60 * MINUTE,
    }
}

impl Fixture {
    pub(crate) fn new(tag: &str) -> Self {
        let dir = TempGuard::unique(&format!("roles-{tag}"));
        let root = dir.join("ws");
        std::fs::create_dir_all(&root).unwrap();
        let mut daemon = Daemon::open(&dir.join("journal.db")).unwrap();
        let clock = Arc::new(AtomicU64::new(START));
        let reader = Arc::clone(&clock);
        daemon.set_clock(Arc::new(move || reader.load(Ordering::SeqCst)));
        daemon.set_wake_tuning(tuning());
        daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "plan".into(),
                root: root.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run = daemon.snapshot().unwrap().runs.last().unwrap().clone();
        let workspace = workspace_key(&run.root, &run.id);
        Self {
            _dir: dir,
            daemon,
            clock,
            plan: run.id,
            workspace,
        }
    }

    pub(crate) fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    pub(crate) fn send(
        &mut self,
        from: &str,
        to: &str,
        body: &str,
        urgent: bool,
    ) -> Result<String, String> {
        self.send_in(&self.plan.clone(), from, to, body, urgent, None)
    }

    pub(crate) fn send_in(
        &mut self,
        run: &RunId,
        from: &str,
        to: &str,
        body: &str,
        urgent: bool,
        forward_of: Option<String>,
    ) -> Result<String, String> {
        let seqs = self
            .daemon
            .execute(Command::MessageSend {
                run_id: run.clone(),
                from: from.into(),
                to: to.into(),
                message_type: "message".into(),
                subject: format!("about {body}"),
                body: body.into(),
                stage_id: None,
                attempt_id: None,
                urgent,
                forward_of,
            })
            .map_err(|error| error.to_string())?;
        Ok(self.daemon.created_ids(&seqs)["message_id"]
            .as_str()
            .unwrap()
            .to_string())
    }

    pub(crate) fn message(&self, id: &str) -> OrchestrationMessage {
        self.daemon.journal.message(id).unwrap().unwrap()
    }

    pub(crate) fn coordinator(&self) -> Role {
        self.daemon
            .journal
            .role(&self.workspace, COORDINATOR_ROLE)
            .unwrap()
            .expect("the Coordinator exists")
    }

    pub(crate) fn pane_id(&self) -> PaneId {
        role_pane_id(&self.workspace, COORDINATOR_ROLE)
    }

    pub(crate) fn agent(&self) -> Option<AgentId> {
        self.daemon.pane_agent(&self.pane_id()).unwrap()
    }

    /// A round of the wake pump; when a keep-awake replace asked to read
    /// the old conversation (`recent_chat`), the read the pump thread runs
    /// off the lock and its next round.
    pub(crate) fn pump(&mut self) {
        self.daemon.pump_wakes().unwrap();
        if self.daemon.run_chat_reads() {
            self.daemon.pump_wakes().unwrap();
        }
    }

    pub(crate) fn brief(&self) -> String {
        let dir = self.daemon.role_work_dir(&self.workspace, COORDINATOR_ROLE);
        std::fs::read_to_string(dir.join("wake-brief.md")).unwrap()
    }

    /// Put the awake Coordinator to sleep as its idle timeout does.
    pub(crate) fn idle_out(&mut self) {
        let pane = self.daemon.pane(&self.pane_id()).unwrap();
        self.advance(3 * MINUTE);
        let now = self.daemon.now();
        self.daemon.sleep_idle_role(&pane, 2, now).unwrap();
        assert!(self.agent().is_none(), "asleep after its idle minutes");
    }

    pub(crate) fn kill_all(&mut self) {
        let panes: Vec<PaneId> = self
            .daemon
            .journal
            .panes()
            .unwrap()
            .into_iter()
            .filter(|pane| pane.sleeping.is_none())
            .map(|pane| pane.id)
            .collect();
        for pane in panes {
            let _ = self.daemon.sleep_pane(&pane, SleepReason::Requested);
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.kill_all();
    }
}

fn role(name: &str) -> Role {
    Role {
        id: "role:check-host".into(),
        workspace_id: "root:c:/ws".into(),
        name: name.into(),
        charter: "Owns the check host: its power, schedule and disk.".into(),
        subscriptions: Vec::new(),
        batch_minutes: 5,
        model: None,
        budget_wakes: 20,
        budget_tokens: 500_000,
        stale_after_days: 7,
        idle_minutes: 2,
        keep_awake: None,
        memory_dir: None,
        refresh_at: ROLE_REFRESH_AT.into(),
        refresh_turns: ROLE_REFRESH_TURNS,
        refresh_tokens: ROLE_REFRESH_TOKENS,
        builtin: false,
        created_by: "user".into(),
        created_at: "1".into(),
        updated_at: "1".into(),
        state: None,
        last_wake: None,
        run_id: None,
    }
}

fn message(id: &str, run: &str, from: &str, body: &str) -> OrchestrationMessage {
    OrchestrationMessage {
        id: id.into(),
        run_id: RunId(run.into()),
        from: from.into(),
        to: "role:check-host".into(),
        message_type: "message".into(),
        subject: format!("subject of {id}"),
        body: body.into(),
        stage_id: None,
        attempt_id: None,
        created_at: "1".into(),
        attention_id: None,
        queued_for: None,
        delivered_at: None,
        undeliverable: None,
        route: None,
    }
}

/// The brief holds the charter, the state file with its path, the user's
/// edits since the last wake and every waiting message with how to reply.
#[test]
fn a_wake_brief_holds_charter_state_user_edits_and_messages() {
    let role = role("Check host");
    let mut routed = message("message-2", "run-9", "agent-4", "the host is down");
    routed.route = Some(MessageRoute {
        urgent: true,
        hops: 1,
        original: Some("message-1".into()),
        routed_from: Some("orchestrator".into()),
        reason: Some("plan \"old\" (run-9) is archived".into()),
    });
    let long = "x".repeat(2000);
    let messages = vec![message("message-1", "run-9", "agent-3", &long), routed];
    let plans = HashMap::from([(RunId("run-9".into()), "Scaleway host".to_string())]);
    let edits = vec![
        RoleDiffLine {
            kind: RoleDiffKind::Heading,
            text: "## Open items".into(),
        },
        RoleDiffLine {
            kind: RoleDiffKind::Added,
            text: "- Ask about the disk.".into(),
        },
    ];
    let text = wake_brief(&WakeBrief {
        role: &role,
        workspace_root: "C:/ws",
        state_file: Path::new("C:/data/roles/ws/check-host.md"),
        state_body: "## Facts\n\n## Decisions\n\n## Open items\n- Ask about the disk.\n",
        state_version: 3,
        user_edits: Some((2, 3, edits)),
        messages: &messages,
        plans: &plans,
        own_run: &RunId("role-check-host-1".into()),
        reason: None,
        rules_note: true,
        recent_chat: None,
        memory: None,
    });
    assert!(text.contains(RULES_NOTE), "the one-time note: {text}");
    assert!(text.contains("## Rules and promises (first;"));
    assert!(
        text.contains("You are Check host (role:check-host)"),
        "{text}"
    );
    assert!(text.contains("fresh conversation"));
    assert!(text.contains("Owns the check host: its power, schedule and disk."));
    assert!(text.contains("## Your state file (version 3)"));
    assert!(text.contains("C:/data/roles/ws/check-host.md"));
    assert!(text.contains("The user edited your state file since your last wake (version 2 to 3)"));
    assert!(text.contains("+- Ask about the disk."));
    assert!(text.contains("## Messages (2), oldest first"));
    assert!(text.contains("### message-1 from agent-3 of plan \"Scaleway host\" (run-9)"));
    assert!(
        text.contains("[cut; read it all with `sambl message show message-1`]"),
        "long bodies are cut"
    );
    assert!(text.contains("(type message, urgent, hops 1)"));
    assert!(
        text.contains("Routed to you: it was for orchestrator (plan \"old\" (run-9) is archived)")
    );
    assert!(text.contains("Reply: `sambl message send --run run-9 --to \"agent-4\" --body '...'`"));
    let context = role_context_prompt(&role, "C:/ws");
    assert!(context.contains("no writable checkout"));
    assert!(context.contains("Every Sambl command is allowed"));
    assert!(context.contains("tells the plan's orchestrator"));
    assert!(context.contains("Never push: only the user's Push answer"));
    assert!(context.contains("sambl plan start --run <id>"));
    assert!(context.contains("--forward <message id>"));
}

/// A message to the Coordinator wakes it into a fresh conversation in its
/// own folder, briefed with the message, which counts as delivered; the
/// next wake is another fresh conversation, never a resume.
#[test]
fn a_role_wakes_fresh_for_each_batch_of_messages() {
    let mut f = Fixture::new("wake");
    let sent = f
        .send("user", "coordinator", "Which plan goes first?", false)
        .unwrap();
    let queued = f.message(&sent);
    assert_eq!(queued.to, COORDINATOR_ROLE);
    assert_eq!(queued.queued_for, Some(f.pane_id()));
    assert!(f.agent().is_none(), "woken by the pump, not inline");

    f.pump();
    let first = f.agent().expect("the Coordinator woke");
    assert!(
        f.message(&sent).delivered_at.is_some(),
        "the brief delivered it"
    );
    assert!(!f.daemon.has_pending_for(&f.pane_id()).unwrap());
    let brief = f.brief();
    assert!(brief.contains("Which plan goes first?"), "{brief}");
    assert!(brief.contains(COORDINATOR_ROLE));
    let pane = f.daemon.pane(&f.pane_id()).unwrap();
    let restart = pane.restart.clone().unwrap();
    let work = f.daemon.role_work_dir(&f.workspace, COORDINATOR_ROLE);
    assert_eq!(Path::new(&restart.cwd), work.as_path(), "its own folder");
    assert!(!restart.cwd.contains("sambl-plans") && !restart.cwd.contains("worktrees"));
    assert!(!restart.profile.args.iter().any(|arg| arg == "--resume"));
    assert!(f
        .daemon
        .role_state_file(&f.workspace, COORDINATOR_ROLE)
        .is_file());
    let wake = f.coordinator().last_wake.expect("RoleWoke journaled");
    assert_eq!(wake.messages, vec![sent.clone()]);
    assert_eq!(wake.agent_id, first.0);

    f.idle_out();
    f.advance(10 * MINUTE);
    let second_message = f
        .send("user", "role:coordinator", "And now?", false)
        .unwrap();
    f.pump();
    let second = f.agent().expect("woken again");
    assert_ne!(second, first, "a new agent: a fresh conversation");
    let pane = f.daemon.pane(&f.pane_id()).unwrap();
    let profile = pane.restart.unwrap().profile;
    assert!(!profile.args.iter().any(|arg| arg == "--resume"));
    if let (Some(old), Some(new)) = (&restart.profile.native_session, &profile.native_session) {
        assert_ne!(old.value, new.value, "a new Claude Code session ID");
    }
    let brief = f.brief();
    assert!(brief.contains("And now?") && !brief.contains("Which plan goes first?"));
    assert_eq!(
        f.coordinator().last_wake.unwrap().messages,
        vec![second_message]
    );
}

/// A role wakes at most once per batch window for what collects, unless a
/// message is urgent; while it is awake its pane queue holds what arrives.
#[test]
fn batching_holds_wakes_and_an_urgent_message_wakes_at_once() {
    let mut f = Fixture::new("batch");
    f.send("user", "coordinator", "first", false).unwrap();
    f.pump();
    assert!(f.agent().is_some());
    // Awake: the next one waits in its queue, no second agent.
    let meanwhile = f.send("user", "coordinator", "meanwhile", false).unwrap();
    assert_eq!(f.message(&meanwhile).queued_for, Some(f.pane_id()));
    f.idle_out();

    // Within 5 minutes of the last wake: it collects.
    let wake_at: u64 = f.coordinator().last_wake.unwrap().at.parse().unwrap();
    assert!(f.daemon.now() - wake_at < 5 * MINUTE);
    f.send("user", "coordinator", "second", false).unwrap();
    f.pump();
    assert!(f.agent().is_none(), "the batch window holds it");
    f.advance(2 * MINUTE + 1);
    f.pump();
    assert!(f.agent().is_some(), "woken at the end of the window");
    let brief = f.brief();
    assert!(
        brief.contains("meanwhile") && brief.contains("second"),
        "{brief}"
    );
    assert!(brief.contains("## Messages (2)"));

    f.idle_out();
    let urgent = f.send("agent-x", "coordinator", "the host is down", true);
    // agent-x exists nowhere, but a message to a role needs no known sender.
    let urgent = urgent.unwrap();
    assert!(f.message(&urgent).urgent());
    f.pump();
    assert!(f.agent().is_some(), "urgent: woken at once");
    assert!(f.coordinator().last_wake.unwrap().urgent);
}

/// A role's message into a plan of another workspace reaches that
/// workspace's role of the same name: queued, its wake scheduled, signed
/// with the sender's workspace. Only the role in its own workspace is
/// itself, and that send is refused, as is an unknown role: nothing is
/// "sent" that is never delivered.
#[test]
fn a_role_message_reaches_the_same_role_of_another_workspace() {
    let mut f = Fixture::new("cross");
    f.send("user", "coordinator", "wake up", false).unwrap();
    f.pump();
    let agent = f.agent().expect("the Coordinator woke");
    let root = Path::new(&f.daemon.run_by_id(&f.plan).unwrap().root).with_file_name("other");
    std::fs::create_dir_all(&root).unwrap();
    f.daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: "other plan".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let other = f.daemon.snapshot().unwrap().runs.last().unwrap().clone();
    let other_workspace = workspace_key(&other.root, &other.id);
    assert_ne!(other_workspace, f.workspace);

    let id = f
        .send_in(
            &other.id,
            &agent.0,
            "coordinator",
            "rebase on main",
            false,
            None,
        )
        .unwrap();
    let message = f.message(&id);
    assert_eq!(message.from, "role:coordinator@ws", "its workspace named");
    assert_eq!(message.to, COORDINATOR_ROLE);
    let pane = role_pane_id(&other_workspace, COORDINATOR_ROLE);
    assert_eq!(message.queued_for, Some(pane.clone()));
    assert!(
        f.daemon.sleep.roles.scheduled.contains_key(&pane.0),
        "its wake is scheduled"
    );
    f.pump();
    assert!(
        f.daemon.pane_agent(&pane).unwrap().is_some(),
        "the other workspace's Coordinator woke"
    );
    assert!(f.message(&id).delivered_at.is_some());
    let dir = f.daemon.role_work_dir(&other_workspace, COORDINATOR_ROLE);
    let brief = std::fs::read_to_string(dir.join("wake-brief.md")).unwrap();
    assert!(
        brief.contains("rebase on main") && brief.contains("role:coordinator@ws"),
        "{brief}"
    );
    // The one that spoke is still awake, never sent its own message.
    assert_eq!(f.agent(), Some(agent.clone()));
    assert!(!f.daemon.has_pending_for(&f.pane_id()).unwrap());

    let messages = f.daemon.journal.messages().unwrap().len();
    let own = f
        .send_in(
            &f.plan.clone(),
            &agent.0,
            "coordinator",
            "note to self",
            false,
            None,
        )
        .unwrap_err();
    assert!(own.contains("cannot message itself"), "{own}");
    let unknown = f
        .send_in(&other.id, &agent.0, "role:nobody", "hello?", false, None)
        .unwrap_err();
    assert!(unknown.contains("unknown role role:nobody"), "{unknown}");
    assert_eq!(
        f.daemon.journal.messages().unwrap().len(),
        messages,
        "neither was journaled as sent"
    );
}

/// Messages nobody owns go to the Coordinator, and the sender is told:
/// an agent that exists nowhere, a stage of no plan. Mistyped names and
/// agents of other plans are still refused; a role hears its mistakes.
#[test]
fn unowned_messages_are_routed_to_the_coordinator() {
    let mut f = Fixture::new("route");
    for (to, why) in [
        ("agent-gone-42", "no agent agent-gone-42 exists in any plan"),
        ("stage-404", "stage stage-404 belongs to no plan"),
    ] {
        let id = f.send("orchestrator", to, "lost", false).unwrap();
        let message = f.message(&id);
        assert_eq!(message.to, COORDINATOR_ROLE);
        let route = message.route.clone().unwrap();
        assert_eq!(route.routed_from.as_deref(), Some(to));
        assert_eq!(route.reason.as_deref(), Some(why));
        assert_eq!(route.hops, 1);
        assert_eq!(
            f.daemon.delivery(&id).unwrap(),
            crate::messages::Delivery::Routed
        );
        let reply = f
            .daemon
            .handle_rpc(RpcRequest {
                jsonrpc: "2.0".into(),
                id: 1,
                method: "cmd".into(),
                params: Command::MessageSend {
                    run_id: f.plan.clone(),
                    from: "orchestrator".into(),
                    to: to.into(),
                    message_type: "message".into(),
                    subject: String::new(),
                    body: "lost again".into(),
                    stage_id: None,
                    attempt_id: None,
                    urgent: false,
                    forward_of: None,
                },
                trace_id: None,
                request_id: None,
            })
            .result
            .unwrap();
        assert_eq!(reply["delivery"], "routed", "{reply}");
        assert_eq!(reply["routed_to"], COORDINATOR_ROLE);
    }
    let error = f
        .send("orchestrator", "orchestator", "typo", false)
        .unwrap_err();
    assert!(error.contains("unknown recipient 'orchestator'"), "{error}");
    let error = f
        .send("orchestrator", "role:nobody", "x", false)
        .unwrap_err();
    assert!(error.contains("unknown role role:nobody"), "{error}");
    // From a role: no routing, and a plan's agents need their run.
    let coordinator_run = role_run_id(&f.workspace, COORDINATOR_ROLE);
    let error = f
        .send_in(
            &coordinator_run,
            COORDINATOR_ROLE,
            "agent-gone-42",
            "x",
            false,
            None,
        )
        .unwrap_err();
    assert!(error.contains("pass --run"), "{error}");
    f.send_in(
        &coordinator_run,
        COORDINATOR_ROLE,
        "user",
        "fyi",
        false,
        None,
    )
    .unwrap();
}

/// A role pane's agent runs every command (ADR-008 section 5, amended
/// 2026-11-21): stage edits, worker, session, landing and settings
/// commands pass the daemon's check. Only a push is refused, whatever the
/// CLI did; answering a release brief stays the user's.
#[test]
fn a_role_pane_runs_every_command_but_a_push() {
    let mut f = Fixture::new("allow");
    f.send("user", "coordinator", "hello", false).unwrap();
    f.pump();
    let agent = f.agent().unwrap();
    let caller = Some(agent.0.as_str());
    let stage = StageId("stage-1".into());
    for allowed in [
        Command::Snapshot,
        Command::PlanAddStage {
            run_id: f.plan.clone(),
            stage_kind: StageKind::Implementor,
            title: "do it".into(),
            spec: String::new(),
            after: None,
            parallel_group: None,
            repos: Vec::new(),
            as_proposed: false,
            test_level: None,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        },
        Command::PlanRemoveStage {
            run_id: f.plan.clone(),
            stage_id: stage.clone(),
            reason: None,
            by: None,
        },
        Command::PlanAcceptProposed {
            run_id: f.plan.clone(),
            stage_id: stage.clone(),
        },
        Command::PlanUpdateStage {
            run_id: f.plan.clone(),
            stage_id: stage.clone(),
            status: StageStatus::Skipped,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        },
        Command::RunStart {
            run_id: f.plan.clone(),
            request: None,
            by: None,
        },
        Command::RunLand {
            run_id: f.plan.clone(),
            repos: None,
            expect: Vec::new(),
            skip_verify: None,
            allow_failed: None,
            by: None,
        },
        Command::RunSetPaused {
            run_id: f.plan.clone(),
            paused: true,
            stop_workers: true,
            by: None,
        },
        Command::RunSetArchived {
            run_id: f.plan.clone(),
            archived: true,
        },
        Command::RunEdit {
            by: None,
            run_id: f.plan.clone(),
            title: Some("renamed".into()),
            parent: None,
            waits: Some(Vec::new()),
        },
        Command::WorkerDone {
            run_id: f.plan.clone(),
            attempt_id: "attempt-1".into(),
            agent_id: agent.clone(),
            outcome: AttemptStatus::Succeeded,
            summary: String::new(),
            handover: None,
        },
        Command::SessionSend {
            agent_id: agent.clone(),
            text: "x".into(),
            trace_id: "t-2".into(),
            raw: false,
        },
        Command::SettingsSet {
            settings: f.daemon.snapshot().unwrap().settings,
        },
        Command::ReleaseStatus {
            workspace_id: f.workspace.clone(),
            repo: None,
            fetch: true,
            by: None,
        },
        Command::RoleSave {
            workspace_id: f.workspace.clone(),
            role_id: COORDINATOR_ROLE.into(),
            body: None,
            by: None,
        },
        Command::MessageSend {
            run_id: f.plan.clone(),
            from: agent.0.clone(),
            to: "orchestrator".into(),
            message_type: "message".into(),
            subject: String::new(),
            body: "x".into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        },
    ] {
        f.daemon
            .check_role_caller(caller, &allowed)
            .unwrap_or_else(|error| panic!("{allowed:?}: {error}"));
    }

    // A push is refused, by the CLI's header and by the command's own
    // issuer alike.
    let push = Command::ReleasePush {
        workspace_id: f.workspace.clone(),
        repo: String::new(),
        base_branch: "main".into(),
        from: String::new(),
        to: String::new(),
    };
    let why = f
        .daemon
        .check_role_caller(caller, &push)
        .unwrap_err()
        .to_string();
    assert!(why.contains("production deploys and migrations"), "{why}");
    assert!(why.contains("Push answer to a release brief"), "{why}");
    assert!(why.contains("sambl release propose"), "{why}");
    // Anyone else is not a role (the push itself is refused elsewhere).
    f.daemon
        .check_role_caller(Some("agent-999"), &push)
        .unwrap();

    // The user types into, resizes, tails and stops the role's own pane
    // (its terminal on the role page): those commands name the agent they
    // act on, not their issuer.
    for session in [
        Command::SessionResize {
            agent_id: agent.clone(),
            cols: 120,
            rows: 40,
        },
        Command::AgentKill {
            agent_id: agent.clone(),
        },
    ] {
        f.daemon
            .check_role_caller(None, &session)
            .unwrap_or_else(|error| panic!("the user's {session:?}: {error}"));
        assert!(f.daemon.role_caller(None, &session).is_none());
    }
    // A command's own issuer makes it the role's too (no header).
    let heartbeat = Command::WorkerHeartbeat {
        run_id: f.plan.clone(),
        attempt_id: "attempt-1".into(),
        agent_id: agent.clone(),
        heartbeat_at: "1".into(),
    };
    assert_eq!(
        f.daemon.role_caller(None, &heartbeat).map(|role| role.id),
        Some(COORDINATOR_ROLE.to_string())
    );

    // Its messages come from the role, not its passing agent ID.
    let id = f
        .send_in(&f.plan.clone(), &agent.0, "user", "a decision", false, None)
        .unwrap();
    assert_eq!(f.message(&id).from, COORDINATOR_ROLE);
}

/// At its turn end (the Stop hook) the role's state file is read back as
/// a new version; a refused save is told to the role once.
#[test]
fn a_role_turn_end_saves_its_state_file() {
    let mut f = Fixture::new("save");
    f.send("user", "coordinator", "remember this", false)
        .unwrap();
    f.pump();
    let agent = f.agent().unwrap();
    let path = f.daemon.role_state_file(&f.workspace, COORDINATOR_ROLE);
    let today = knowledge::date_of(&Daemon::now_millis().to_string());
    std::fs::write(
        &path,
        format!("## Facts\n- Plans land in order.\n  verified: {today}\n\n## Decisions\n\n## Open items\n"),
    )
    .unwrap();
    let run = role_run_id(&f.workspace, COORDINATOR_ROLE);
    let stop = |f: &mut Fixture| {
        f.daemon
            .execute(Command::AgentWaiting {
                run_id: run.clone(),
                agent_id: agent.clone(),
                attempt_id: None,
                event: "stop".into(),
                message: "done".into(),
                context_tokens: None,
                limit: None,
                error: None,
            })
            .unwrap()
    };
    stop(&mut f);
    let state = f.coordinator().state.expect("saved at turn end");
    assert_eq!(state.version, 1);
    assert_eq!(state.by, COORDINATOR_ROLE);
    assert!(
        !f.daemon
            .journal
            .attention()
            .unwrap()
            .iter()
            .any(|item| item.kind.as_deref() == Some(ATTENTION_WAITING)),
        "a role raises no waiting item"
    );

    std::fs::write(&path, "## Decisions\n").unwrap();
    stop(&mut f);
    stop(&mut f);
    let notices: Vec<OrchestrationMessage> = f
        .daemon
        .journal
        .messages()
        .unwrap()
        .into_iter()
        .filter(|message| message.message_type == "role_state_refused")
        .collect();
    assert_eq!(notices.len(), 1, "told once per text");
    assert_eq!(notices[0].to, COORDINATOR_ROLE);
    assert_eq!(f.coordinator().state.unwrap().version, 1);
}

/// The user's edits since the last wake are in the next wake's brief.
#[test]
fn the_next_wake_shows_the_users_state_edits() {
    let mut f = Fixture::new("edits");
    f.send("user", "coordinator", "one", false).unwrap();
    f.pump();
    f.idle_out();
    f.daemon
        .execute(Command::RoleSave {
            workspace_id: f.workspace.clone(),
            role_id: COORDINATOR_ROLE.into(),
            body: Some("## Facts\n\n## Decisions\n\n## Open items\n- Ask about releases.\n".into()),
            by: None,
        })
        .unwrap();
    f.advance(10 * MINUTE);
    f.send("user", "coordinator", "two", true).unwrap();
    f.pump();
    let brief = f.brief();
    assert!(
        brief.contains("The user edited your state file since your last wake (version 0 to 1)"),
        "{brief}"
    );
    assert!(brief.contains("+- Ask about releases."), "{brief}");
}

/// A wake moves Decisions past the live window into the archive before it
/// writes the state file, and the first wake of a role whose file has no
/// Rules and promises tells it about them once.
#[test]
fn a_wake_archives_old_decisions_and_tells_about_rules_once() {
    let mut f = Fixture::new("archive");
    let decisions: String = (1..=70)
        .map(|i| format!("- 2026-11-{:02} · Decision {i}.\n", 1 + i % 20))
        .collect();
    let body = format!("## Facts\n\n## Decisions\n{decisions}\n## Open items\n");
    f.daemon
        .save_role_state(
            &f.workspace,
            COORDINATOR_ROLE,
            Some(body),
            Some(AgentId(COORDINATOR_ROLE.into())),
        )
        .unwrap();
    f.send("user", "coordinator", "one", false).unwrap();
    f.pump();
    assert!(f.agent().is_some());
    assert_eq!(
        f.daemon
            .journal
            .count_events("role-decisions-archived")
            .unwrap(),
        1
    );
    let file =
        std::fs::read_to_string(f.daemon.role_state_file(&f.workspace, COORDINATOR_ROLE)).unwrap();
    assert!(
        file.contains("## Decisions\n- (30 earlier decisions: sambl role state --decisions)\n- 2026-11-12 · Decision 31.\n"),
        "{file}"
    );
    let brief = f.brief();
    assert!(brief.contains("(30 earlier decisions"), "{brief}");
    assert!(brief.contains(RULES_NOTE), "{brief}");
    assert!(
        !brief.contains("The user edited your state file"),
        "the archive is no user edit: {brief}"
    );
    assert!(f.coordinator().last_wake.unwrap().rules_note);

    f.idle_out();
    f.advance(10 * MINUTE);
    f.send("user", "coordinator", "two", true).unwrap();
    f.pump();
    let brief = f.brief();
    assert!(
        brief.contains("two") && !brief.contains(RULES_NOTE),
        "once: {brief}"
    );
    assert!(f.coordinator().last_wake.unwrap().rules_note, "still told");
    assert_eq!(
        f.daemon
            .journal
            .count_events("role-decisions-archived")
            .unwrap(),
        1
    );
}

/// More than three hops, or more than twenty messages between the same
/// two roles in an hour, is held with an item for the user.
#[test]
fn the_loop_guard_holds_long_chains_and_chatty_role_pairs() {
    let mut f = Fixture::new("loop");
    let mut id = f.send("user", "coordinator", "start", false).unwrap();
    for hop in 1..=4u32 {
        id = f
            .send_in(
                &f.plan.clone(),
                "orchestrator",
                "user",
                "again",
                false,
                Some(id.clone()),
            )
            .unwrap();
        let message = f.message(&id);
        assert_eq!(message.hops(), hop);
        let held = message
            .undeliverable
            .as_deref()
            .is_some_and(|why| why.starts_with("held by the loop guard"));
        assert_eq!(held, hop > ROLE_MAX_HOPS, "hop {hop}");
    }
    assert_eq!(
        f.daemon.delivery(&id).unwrap(),
        crate::messages::Delivery::Held
    );

    f.daemon
        .execute(Command::RoleCreate {
            workspace_id: f.workspace.clone(),
            role_id: "check-host".into(),
            name: "Check host".into(),
            charter: "Owns the check host.".into(),
            subscriptions: Vec::new(),
            batch_minutes: None,
            model: None,
            budget_wakes: None,
            budget_tokens: None,
            stale_after_days: None,
            idle_minutes: None,
            by: None,
        })
        .unwrap();
    let run = role_run_id(&f.workspace, "role:check-host");
    for n in 0..ROLE_PAIR_MAX_PER_HOUR {
        let id = f
            .send_in(
                &run,
                "role:check-host",
                "coordinator",
                &format!("n{n}"),
                false,
                None,
            )
            .unwrap();
        assert!(f.message(&id).undeliverable.is_none(), "message {n}");
    }
    let held = f
        .send_in(
            &run,
            "role:check-host",
            "coordinator",
            "one too many",
            false,
            None,
        )
        .unwrap();
    let why = f.message(&held).undeliverable.unwrap();
    assert!(
        why.contains("more than 20 messages within an hour"),
        "{why}"
    );
    let items: Vec<AttentionItem> = f
        .daemon
        .journal
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_ROLE_LOOP))
        .collect();
    assert_eq!(items.len(), 2);
    assert!(items.iter().any(|item| item.label.contains(&held)));
    // An hour later the pair may talk again.
    f.advance(61 * MINUTE);
    let id = f
        .send_in(&run, "role:check-host", "coordinator", "later", false, None)
        .unwrap();
    assert!(f.message(&id).undeliverable.is_none());
}

/// What a plan's orchestrator is told a role did: landing, archiving and
/// worker commands by name; reads and commands that tell on their own
/// nothing.
#[test]
fn a_roles_change_is_named_for_the_orchestrator() {
    let run_id = RunId("run-1".into());
    let land = Command::RunLand {
        run_id: run_id.clone(),
        repos: None,
        expect: Vec::new(),
        skip_verify: None,
        allow_failed: None,
        by: None,
    };
    assert_eq!(role_change_text(&land).as_deref(), Some("landed this plan"));
    let archive = Command::RunSetArchived {
        run_id: run_id.clone(),
        archived: true,
    };
    assert_eq!(
        role_change_text(&archive).as_deref(),
        Some("archived this plan")
    );
    let restart = Command::AttemptRestart {
        attempt_id: "attempt-1".into(),
    };
    assert_eq!(
        role_change_text(&restart).as_deref(),
        Some("ran `attempt-restart`")
    );
    for quiet in [
        Command::Snapshot,
        Command::RunStart {
            run_id: run_id.clone(),
            request: None,
            by: None,
        },
        Command::RunSetPaused {
            run_id,
            paused: true,
            stop_workers: true,
            by: None,
        },
    ] {
        assert_eq!(role_change_text(&quiet), None, "{quiet:?}");
    }
}

/// A Coordinator's chat (its role run, no Run record) takes a file like a
/// plan's chat: saved in the role run's chat files, an image is read back
/// for the bubble, and the message carrying its absolute path reaches the
/// Coordinator's pane.
#[test]
fn a_coordinator_chat_takes_an_image_and_its_pane_gets_the_path() {
    let mut f = Fixture::new("chat-file");
    f.daemon.ensure_coordinator(&f.workspace).unwrap();
    let role_run = role_run_id(&f.workspace, COORDINATOR_ROLE);
    assert!(f.daemon.journal.run(&role_run).unwrap().is_none());

    // The upload route's target: the role run's own folder.
    let (target, folder) = f.daemon.chat_file_target(&role_run.0).unwrap();
    assert_eq!(folder, crate::scratch::owner_dir(&role_run.0));
    assert_eq!(target.dir, f.daemon.chat_files_root().join(&folder));
    let saved = crate::attachments::save(
        &target,
        "IMG_0001.jpg",
        Some("image/jpeg"),
        10,
        &mut &b"jpeg-bytes"[..],
    )
    .unwrap();
    assert!(saved.path.is_absolute(), "{:?}", saved.path);

    // Read back for the chat bubble.
    let (image, ext) = f.daemon.chat_image_file(&folder, &saved.name).unwrap();
    assert_eq!(image, saved.path);
    assert_eq!(ext, "jpg");
    assert_eq!(
        crate::brief_files::read_image(&image).unwrap(),
        b"jpeg-bytes"
    );

    // The phone's message: the text, then the path under its header.
    let path = saved.path.to_string_lossy().into_owned();
    let body = format!("The bug\n\nAttached files (paths on this computer):\n{path}");
    let sent = f
        .send_in(&role_run, "user", "role:coordinator", &body, false, None)
        .unwrap();
    assert_eq!(f.message(&sent).run_id, role_run);
    assert_eq!(f.message(&sent).queued_for, Some(f.pane_id()));
    f.pump();
    assert!(f.agent().is_some(), "the Coordinator woke");
    assert!(f.message(&sent).delivered_at.is_some());
    let brief = f.brief();
    assert!(brief.contains(&path), "{brief}");

    // Neither a run nor a role: still refused.
    for unknown in ["role-coordinator-00000000", "run-nope", ""] {
        let refused = f.daemon.chat_file_target(unknown).unwrap_err();
        assert_eq!(refused.status, 404, "{unknown}");
    }
    let _ = std::fs::remove_dir_all(&target.dir);
}
