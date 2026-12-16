//! Sleeping and waking panes, against a file-backed journal, a fake `omp`
//! (a copy of the test fake agent: it echoes what is typed and ignores its
//! arguments)
//! and an injectable clock. Never a real agent.

use crate::*;
use sambl_natives::scratch::TempGuard;
use std::sync::atomic::{AtomicU64, Ordering};

const START: u64 = 1_000_000_000;
const MINUTE: u64 = 60_000;

struct Fixture {
    dir: TempGuard,
    daemon: Daemon,
    clock: Arc<AtomicU64>,
    omp: PathBuf,
}

/// What a test types into a pane, instead of the pane's real stdin. The
/// real one is kept open: closing it would end the agent.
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

fn tuning() -> WakeTuning {
    WakeTuning {
        concurrency: 2,
        stagger_ms: 1_000,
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
        screen_save_ms: 0,
    }
}

fn scratch(tag: &str) -> TempGuard {
    let dir = TempGuard::unique(&format!("sleep-{tag}"));
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    dir
}

fn fake_omp(dir: &Path) -> PathBuf {
    sambl_test_fakes::copy_fake_agent("omp", &dir.join("bin"))
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = scratch(tag);
        let omp = fake_omp(&dir);
        let mut fixture = Self {
            daemon: Daemon::open(&dir.join("journal.db")).unwrap(),
            dir,
            clock: Arc::new(AtomicU64::new(START)),
            omp,
        };
        fixture.install_clock();
        fixture
    }

    fn install_clock(&mut self) {
        let clock = Arc::clone(&self.clock);
        self.daemon
            .set_clock(Arc::new(move || clock.load(Ordering::SeqCst)));
        self.daemon.set_wake_tuning(tuning());
    }

    /// Close this daemon and open the journal again, as a restart does: its
    /// agents end without their exits journaled (a pane whose exit was
    /// journaled was dead before the restart, and stays so).
    fn restart(&mut self) {
        for pty in self.daemon.ptys.values() {
            let _ = pty.child.lock().unwrap().kill();
        }
        let journal = self.dir.join("journal.db");
        // The old daemon (and its journal handle) goes first.
        self.daemon = Daemon::in_memory().unwrap();
        self.daemon = Daemon::open(&journal).unwrap();
        self.install_clock();
    }

    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    fn now(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn plan(&mut self, name: &str) -> RunId {
        let root = self.dir.join(name);
        std::fs::create_dir_all(&root).unwrap();
        self.daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: name.into(),
                root: root.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        self.daemon
            .snapshot()
            .unwrap()
            .runs
            .last()
            .unwrap()
            .id
            .clone()
    }

    fn spawn(&mut self, run_id: &RunId, pane: &str, name: &str) -> AgentId {
        self.daemon
            .execute(Command::AgentSpawn {
                run_id: run_id.clone(),
                pane_id: PaneId(pane.into()),
                profile: AgentProfile {
                    skip_permissions: None,
                    permission_mode: None,
                    allowed_tools: Vec::new(),
                    name: name.into(),
                    binary: self.omp.to_string_lossy().into_owned(),
                    args: Vec::new(),
                    profile: String::new(),
                    native_session: None,
                    claude_account: None,
                    claude_fork_from: None,
                },
            })
            .unwrap();
        self.agent_in(pane).expect("spawned agent is live")
    }

    /// Give `pane` an omp conversation to resume, as omp itself would write
    /// it into the pane's session directory.
    fn omp_session(&self, pane: &str, id: &str) {
        let pane = self.pane(pane);
        let cwd = pane.restart.unwrap().cwd;
        let dir = self.daemon.pane_session_dir(&pane.id).unwrap().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let header = serde_json::json!({"type":"session","version":3,"id":id,"cwd":cwd});
        std::fs::write(
            dir.join("conversation.jsonl"),
            format!("{{\"type\":\"title\",\"title\":\"t\"}}\n{header}\n"),
        )
        .unwrap();
    }

    fn pane(&self, pane: &str) -> Pane {
        self.daemon
            .snapshot()
            .unwrap()
            .panes
            .into_iter()
            .find(|candidate| candidate.id.0 == pane)
            .unwrap()
    }

    fn agent_in(&self, pane: &str) -> Option<AgentId> {
        self.daemon.pane_agent(&PaneId(pane.into())).unwrap()
    }

    fn sleep_of(&self, pane: &str) -> Option<PaneSleep> {
        self.pane(pane).sleeping
    }

    fn typed(&self, agent: &AgentId) -> Typed {
        let typed = Typed::default();
        let real = std::mem::replace(
            &mut *self.daemon.ptys[&agent.0].write.lock().unwrap(),
            Box::new(typed.clone()),
        );
        *typed.1.lock().unwrap() = Some(real);
        typed
    }

    /// Wait until the agent's screen shows its idle, empty input box.
    fn wait_for_input_box(&mut self, agent: &AgentId) {
        for _ in 0..400 {
            if self.daemon.input_hold(agent).is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("{} never showed its input box", agent.0);
    }

    /// Whether an agent still waking or owed a restart notice has not
    /// drawn its input box yet.
    fn owed_agent_without_input_box(&mut self) -> bool {
        let sleep = &self.daemon.sleep;
        let owed: Vec<AgentId> = sleep
            .waking
            .values()
            .map(|waking| waking.agent_id.clone())
            .chain(sleep.notices.values().map(|notice| notice.agent_id.clone()))
            .collect();
        owed.iter().any(|agent| {
            matches!(
                self.daemon.input_screen(agent),
                crate::dialog::Screen::NoInputBox
            )
        })
    }

    fn wait_for_output(&self, agent: &AgentId) {
        for _ in 0..200 {
            if self.daemon.last_output(agent).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("{} printed nothing", agent.0);
    }

    /// Wait until `agent` printed `text`.
    fn wait_for_text(&self, agent: &AgentId, text: &str) {
        for _ in 0..400 {
            let printed = {
                let ring = self.daemon.rings[&agent.0].lock().unwrap();
                String::from_utf8_lossy(&ring.bytes.iter().copied().collect::<Vec<u8>>())
                    .into_owned()
            };
            if printed.contains(text) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("{} never printed {text:?}", agent.0);
    }

    /// Wait until output stamped `at` arrived (the echo of typed input).
    fn wait_for_output_at(&self, agent: &AgentId, at: u64) {
        for _ in 0..200 {
            if self.daemon.last_output(agent) == Some(at) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("{} printed nothing at {at}", agent.0);
    }

    fn message(&mut self, run_id: &RunId, from: &str, to: &str, body: &str) -> String {
        self.daemon
            .execute(Command::MessageSend {
                run_id: run_id.clone(),
                from: from.into(),
                to: to.into(),
                message_type: "worker_done".into(),
                subject: body.into(),
                body: body.into(),
                stage_id: None,
                attempt_id: None,
                urgent: false,
                forward_of: None,
            })
            .unwrap();
        self.daemon
            .snapshot()
            .unwrap()
            .messages
            .last()
            .unwrap()
            .id
            .clone()
    }

    fn events(&self, kind: fn(&Event) -> bool) -> usize {
        self.daemon
            .read_after(0, u64::MAX)
            .unwrap()
            .iter()
            .filter(|event| kind(&event.event))
            .count()
    }

    fn kill_all(&mut self) {
        for agent in self.daemon.snapshot().unwrap().agents {
            let _ = self
                .daemon
                .execute(Command::AgentKill { agent_id: agent.id });
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.kill_all();
        self.daemon = Daemon::in_memory().unwrap();
    }
}

fn running_attempt(fixture: &mut Fixture, run_id: &RunId, n: u32) -> (String, PaneId) {
    let stage_id = StageId(format!("stage-{}-{n}", run_id.0));
    let attempt_id = format!("attempt-{}-{n}", run_id.0);
    let pane_id = PaneId(format!("pane-{attempt_id}"));
    let journal = &mut fixture.daemon.journal;
    journal
        .append(&Event::StageAdded {
            run_id: run_id.clone(),
            stage: Stage {
                auto_accepted: false,
                id: stage_id.clone(),
                kind: StageKind::Implementor,
                title: format!("work {n}"),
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
    journal
        .append(&Event::AttemptCreated {
            attempt: StageAttempt {
                briefed_knowledge: Vec::new(),
                start_commits: Vec::new(),
                cloud: None,
                handover: None,
                brief_sections: None,
                id: attempt_id.clone(),
                run_id: run_id.clone(),
                stage_id,
                number: 1,
                status: AttemptStatus::Running,
                agent_id: Some(AgentId(format!("agent-{attempt_id}"))),
                started_at: Some("1".into()),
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
    (attempt_id, pane_id)
}

/// A running worker's pane, journaled as if its agent had been launched
/// (a shell that ignores the brief appended to its arguments).
fn journal_worker(fixture: &mut Fixture, run_id: &RunId, n: u32) -> PaneId {
    let (attempt_id, pane_id) = running_attempt(fixture, run_id, n);
    let cwd = fixture.dir.to_string_lossy().into_owned();
    fixture
        .daemon
        .journal
        .append(&Event::AgentSpawned {
            agent: Agent {
                id: AgentId(format!("agent-{attempt_id}")),
                profile: "worker".into(),
                run_id: run_id.clone(),
                pane_id: pane_id.clone(),
            },
            pane: Pane {
                id: pane_id.clone(),
                run_id: run_id.clone(),
                title: format!("worker · work {n}"),
                restart: Some(PaneRestart {
                    cwd,
                    profile: AgentProfile {
                        skip_permissions: None,
                        permission_mode: None,
                        allowed_tools: Vec::new(),
                        name: "worker".into(),
                        binary: "cmd".into(),
                        args: vec![
                            "/c".into(),
                            "echo WORKER & %SystemRoot%\\System32\\timeout.exe /t 60 >nul & rem"
                                .into(),
                        ],
                        profile: String::new(),
                        native_session: None,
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
    pane_id
}

#[test]
fn archiving_a_plan_puts_its_agent_panes_to_sleep_and_leaves_other_plans_running() {
    let mut f = Fixture::new("archive");
    let plan = f.plan("archived");
    let other = f.plan("other");
    let orchestrator = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&orchestrator);
    f.spawn(&plan, "pane-helper", "omp");
    // A worker of another plan, live, and that plan's orchestrator.
    let (_, worker_pane) = running_attempt(&mut f, &other, 1);
    let worker = f.spawn(&other, &worker_pane.0, "worker · work 1");
    f.spawn(&other, "pane-other-orch", "orchestrator");

    f.daemon
        .execute(Command::RunSetArchived {
            run_id: plan.clone(),
            archived: true,
        })
        .unwrap();

    for pane in ["pane-orch", "pane-helper"] {
        let sleep = f.sleep_of(pane).expect("asleep");
        assert_eq!(sleep.reason, SleepReason::Archived);
        assert_eq!(sleep.at, START.to_string());
        assert!(f.agent_in(pane).is_none(), "{pane} stopped");
    }
    let orch = f.pane("pane-orch");
    assert_eq!(orch.title, "orchestrator", "role kept");
    assert_eq!(orch.run_id, plan, "run binding kept");
    assert!(
        orch.sleeping.unwrap().screen.contains("sambl fake omp"),
        "the last screen is kept"
    );
    assert!(
        f.daemon.live_pty(&worker).is_some(),
        "other plans keep running"
    );
    assert!(f.sleep_of(&worker_pane.0).is_none());
    assert!(f.agent_in("pane-other-orch").is_some());
    // Distinct from an exited agent: the pane is still there.
    assert_eq!(f.daemon.snapshot().unwrap().panes.len(), 4);
}

#[test]
fn idle_panes_sleep_after_their_timeout_but_never_mid_turn_or_while_the_plan_works() {
    let mut f = Fixture::new("idle");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-orch", "orchestrator");
    // Its input box, not just its first output: a line typed before the box
    // shows waits in the outbox, a later pump types it with the advanced
    // clock as its activity, and the pane never counts as idle.
    f.wait_for_input_box(&agent);
    f.omp_session("pane-orch", "01a0dcf9-1111-4111-8111-111111111111");

    f.advance(59 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert!(
        f.sleep_of("pane-orch").is_none(),
        "not idle for an hour yet"
    );

    // Typed input is activity.
    f.daemon
        .execute(Command::SessionSend {
            agent_id: agent.clone(),
            text: "rem still here".into(),
            trace_id: String::new(),
            raw: false,
        })
        .unwrap();
    assert!(
        f.daemon.sleep.outbox.is_empty(),
        "typed at once, not queued"
    );
    f.wait_for_output_at(&agent, f.now());
    // Its whole answer, not just the echo: output after it is stamped with
    // the advanced clock below.
    f.wait_for_text(&agent, "fake omp got: rem still here");
    f.wait_for_input_box(&agent);
    f.advance(2 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert!(f.sleep_of("pane-orch").is_none(), "input restarts the hour");

    // A stage of the plan is running: its orchestrator is needed.
    let (attempt, _) = running_attempt(&mut f, &plan, 1);
    f.advance(61 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert!(f.sleep_of("pane-orch").is_none(), "the plan is working");
    f.daemon
        .journal
        .append(&Event::AttemptFinished {
            attempt_id: attempt,
            status: AttemptStatus::Succeeded,
            finished_at: "2".into(),
            exit_reason: None,
        })
        .unwrap();
    f.daemon
        .journal
        .append(&Event::StageUpdated {
            run_id: plan.clone(),
            stage_id: StageId(format!("stage-{}-1", plan.0)),
            status: StageStatus::Done,
            progress: 1.0,
            done_items: 1,
            total_items: 1,
        })
        .unwrap();

    // Output in the last minute: mid-turn.
    f.daemon.rings[&agent.0].lock().unwrap().last_output = f.now() - 30_000;
    f.daemon.pump_wakes().unwrap();
    assert!(f.sleep_of("pane-orch").is_none(), "never mid-turn");

    f.daemon.rings[&agent.0].lock().unwrap().last_output = f.now() - 61 * MINUTE;
    f.daemon.pump_wakes().unwrap();
    let sleep = f.sleep_of("pane-orch").expect("idle orchestrator sleeps");
    assert_eq!(sleep.reason, SleepReason::Idle);
    assert_eq!(sleep.cannot_resume, None);
}

#[test]
fn idle_timeouts_follow_settings_and_plan_overrides_and_zero_never_sleeps() {
    let mut f = Fixture::new("idle-settings");
    let archived = f.plan("archived");
    let never = f.plan("never");
    for (run, pane, id) in [
        (&archived, "pane-a", "01a0dcf9-6666-4666-8666-666666666666"),
        (&never, "pane-n", "01a0dcf9-7777-4777-8777-777777777777"),
    ] {
        let agent = f.spawn(run, pane, "orchestrator");
        f.wait_for_output(&agent);
        f.omp_session(pane, id);
    }
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: never.clone(),
            settings: PlanSettings {
                orchestrator_idle_sleep_minutes: Some(0),
                ..PlanSettings::default()
            },
        })
        .unwrap();
    f.daemon
        .execute(Command::SettingsSet {
            settings: GlobalSettings {
                archived_idle_sleep_minutes: 5,
                ..GlobalSettings::default()
            },
        })
        .unwrap();
    // Archived, then woken on demand: it sleeps again after 5 idle minutes.
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: archived.clone(),
            archived: true,
        })
        .unwrap();
    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-a".into()),
            fresh: false,
        })
        .unwrap();
    let woken = f.agent_in("pane-a").expect("woken");
    // Not just its first output: startup output after it is stamped with
    // the advanced clock below, and the pane counted as mid-turn.
    f.wait_for_input_box(&woken);
    f.advance(4 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert!(f.sleep_of("pane-a").is_none());
    f.advance(2 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.sleep_of("pane-a").unwrap().reason, SleepReason::Idle);

    f.advance(600 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert!(f.sleep_of("pane-n").is_none(), "0 = never");
}

#[test]
fn wake_resumes_the_same_session_in_the_same_pane_and_role() {
    let mut f = Fixture::new("wake");
    let plan = f.plan("plan");
    let before = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&before);
    let id = "01a0dcf9-2222-4222-8222-222222222222";
    f.omp_session("pane-orch", id);
    // A native session reference recorded with the pane survives the trip.
    let native = NativeSessionRef {
        version: 1,
        provider: "omp".into(),
        value: id.into(),
    };
    let mut pane = f.pane("pane-orch");
    pane.restart.as_mut().unwrap().profile.native_session = Some(native.clone());
    f.daemon
        .journal
        .append(&Event::AgentSpawned {
            agent: f
                .daemon
                .journal
                .agents()
                .unwrap()
                .into_iter()
                .find(|agent| agent.id == before)
                .unwrap(),
            pane,
        })
        .unwrap();

    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    let sleep = f.sleep_of("pane-orch").unwrap();
    assert_eq!(sleep.reason, SleepReason::Requested);
    assert_eq!(sleep.cannot_resume, None);
    assert!(f.daemon.live_pty(&before).is_none());

    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-orch".into()),
            fresh: false,
        })
        .unwrap();
    let after = f.agent_in("pane-orch").expect("woken");
    assert_ne!(after, before, "a new process, a new agent ID");
    let pane = f.pane("pane-orch");
    assert!(pane.sleeping.is_none());
    assert_eq!(pane.title, "orchestrator");
    assert_eq!(pane.run_id, plan);
    assert_eq!(
        pane.restart.unwrap().profile.native_session,
        Some(native),
        "the native session reference is kept"
    );
    assert_eq!(
        f.events(|event| matches!(event, Event::PaneWoken { fresh: false, .. })),
        1
    );
    // Its orchestrator role still routes messages to it.
    assert_eq!(
        f.daemon.orchestrator_pane(&plan).unwrap().unwrap().id.0,
        "pane-orch"
    );
    // Waking an awake pane is a no-op.
    assert!(f
        .daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-orch".into()),
            fresh: false,
        })
        .unwrap()
        .is_empty());
}

#[test]
fn a_pane_without_a_conversation_cannot_wake_but_can_start_a_new_one() {
    let mut f = Fixture::new("cannot");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&agent);
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    let reason = f.sleep_of("pane-orch").unwrap().cannot_resume;
    assert!(
        reason
            .as_deref()
            .is_some_and(|reason| reason.contains("no omp session")),
        "{reason:?}"
    );
    let refused = f
        .daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-orch".into()),
            fresh: false,
        })
        .unwrap_err();
    assert!(refused.to_string().contains("cannot resume"), "{refused}");
    assert!(
        f.agent_in("pane-orch").is_none(),
        "never a blank conversation"
    );
    assert_eq!(
        f.events(|event| matches!(event, Event::PaneWakeFailed { .. })),
        1
    );
    assert!(f.sleep_of("pane-orch").is_some());

    // A legacy pane (no session directory at all) says so.
    let dir = f
        .daemon
        .pane_session_dir(&PaneId("pane-orch".into()))
        .unwrap()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(f
        .daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-orch".into()),
            fresh: false,
        })
        .unwrap_err()
        .to_string()
        .contains("predates per-pane session directories"));

    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-orch".into()),
            fresh: true,
        })
        .unwrap();
    assert!(f.agent_in("pane-orch").is_some(), "a new conversation");
    let pane = f.pane("pane-orch");
    assert!(pane.sleeping.is_none());
    assert_eq!(pane.title, "orchestrator");
}

#[test]
fn a_message_wakes_a_sleeping_orchestrator_and_arrives_once_in_order() {
    let mut f = Fixture::new("message");
    let plan = f.plan("plan");
    let old = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&old);
    f.omp_session("pane-orch", "01a0dcf9-3333-4333-8333-333333333333");
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    assert!(f.sleep_of("pane-orch").is_some());

    let first = f.message(&plan, "agent-worker", "orchestrator", "first report");
    // Addressed by the agent ID the orchestrator had before it slept.
    let second = f.message(&plan, "user", &old.0, "second report");
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageQueued { .. })),
        2
    );
    assert_eq!(f.daemon.wakes_in_flight(), (1, 0), "one wake queued");

    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in("pane-orch").expect("the message woke it");
    let typed = f.typed(&agent);
    assert_eq!(f.daemon.wakes_in_flight(), (0, 1), "waking, not ready yet");
    f.daemon.pump_wakes().unwrap();
    assert!(typed.text().is_empty(), "nothing typed before it is ready");
    // A third message while it wakes waits behind the first two.
    let third = f.message(&plan, "agent-worker", "orchestrator", "third report");
    // Under load the fake may not have drawn its box yet.
    f.wait_for_input_box(&agent);

    for _ in 0..8 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
    }
    let text = typed.text();
    let at = |id: &str| {
        let header = format!("[Sambl message {id}]");
        assert_eq!(text.matches(&header).count(), 1, "{id} once: {text:?}");
        text.find(&header).unwrap()
    };
    assert!(
        at(&first) < at(&second) && at(&second) < at(&third),
        "{text:?}"
    );
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageDelivered { .. })),
        3
    );
    assert!(f
        .daemon
        .snapshot()
        .unwrap()
        .messages
        .iter()
        .all(|message| message.delivered_at.is_some()));

    // Live and ready: typed right away, nothing queued.
    let fourth = f.message(&plan, "agent-worker", "orchestrator", "fourth report");
    assert!(typed.text().contains(&format!("[Sambl message {fourth}]")));
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageQueued { .. })),
        3
    );
}

/// A role's message (the Coordinator's `sambl message send --run <plan>
/// --to orchestrator`) wakes the sleeping orchestrator of a live plan, as
/// any message does; one for an archived plan's orchestrator still goes
/// to the Coordinator.
#[test]
fn a_role_message_wakes_the_sleeping_orchestrator_of_a_live_plan() {
    let mut f = Fixture::new("role-wakes");
    let plan = f.plan("plan");
    let old = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&old);
    f.omp_session("pane-orch", "01a0dcf9-7777-4777-8777-777777777777");
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    let id = f.message(&plan, COORDINATOR_ROLE, "orchestrator", "please go on");
    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in("pane-orch").expect("the role's message woke it");
    assert_ne!(agent, old);
    let typed = f.typed(&agent);
    f.wait_for_input_box(&agent);
    for _ in 0..8 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
    }
    assert!(
        typed.text().contains(&format!("[Sambl message {id}]")),
        "{:?}",
        typed.text()
    );

    let archived = f.plan("archived");
    let other = f.spawn(&archived, "pane-old", "orchestrator");
    f.wait_for_output(&other);
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: archived.clone(),
            archived: true,
        })
        .unwrap();
    let lost = f.message(&archived, "agent-worker", "orchestrator", "too late");
    f.daemon.pump_wakes().unwrap();
    assert_eq!(
        f.daemon.delivery(&lost).unwrap(),
        crate::messages::Delivery::Routed
    );
    assert!(f.agent_in("pane-old").is_none(), "an archived plan sleeps");
    let routed = f.daemon.journal.message(&lost).unwrap().unwrap();
    assert_eq!(routed.to, COORDINATOR_ROLE);
    assert_eq!(
        routed.route.and_then(|route| route.routed_from).as_deref(),
        Some("orchestrator")
    );
}

#[test]
fn a_woken_agent_whose_input_box_is_up_is_ready_without_waiting_for_quiet() {
    let mut f = Fixture::new("ready-box");
    let plan = f.plan("plan");
    let old = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&old);
    f.omp_session("pane-orch", "01a0dcf9-6666-4666-8666-666666666666");
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    // A quiet that never comes (an animated status line): only the input
    // box makes it ready, and never before the minimum after launch (a
    // resumed Claude Code drops the start of text typed while it loads).
    f.daemon.set_wake_tuning(WakeTuning {
        ready_quiet_ms: 60_000,
        ready_min_ms: 2_000,
        ready_timeout_ms: 120_000,
        ..tuning()
    });
    let id = f.message(&plan, "agent-worker", "orchestrator", "report");
    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in("pane-orch").expect("the message woke it");
    let typed = f.typed(&agent);
    f.wait_for_input_box(&agent);
    f.daemon.pump_wakes().unwrap();
    f.advance(300);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(
        f.daemon.wakes_in_flight(),
        (0, 1),
        "its box is up, but the minimum is not over"
    );
    assert!(typed.text().is_empty(), "nothing typed before the minimum");
    f.advance(1_800);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(
        f.daemon.wakes_in_flight(),
        (0, 0),
        "ready from its input box once the minimum is over"
    );
    f.advance(300);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(
        typed
            .text()
            .matches(&format!("[Sambl message {id}]"))
            .count(),
        1,
        "typed once, without waiting for a quiet: {:?}",
        typed.text()
    );
}

/// A backlog (an agent asleep or held for long) arrives as one digest that
/// lists every message, not a prompt each; all of them count as delivered.
#[test]
fn a_backlog_of_messages_arrives_as_one_digest() {
    let mut f = Fixture::new("digest");
    let plan = f.plan("plan");
    let old = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&old);
    f.omp_session("pane-orch", "01a0dcf9-7777-4777-8777-777777777777");
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    let ids: Vec<String> = (1..=6)
        .map(|n| {
            f.message(
                &plan,
                "agent-worker",
                "orchestrator",
                &format!("report {n}\nwith details"),
            )
        })
        .collect();
    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in("pane-orch").expect("the messages woke it");
    let typed = f.typed(&agent);
    f.wait_for_input_box(&agent);
    for _ in 0..8 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
    }
    let text = typed.text();
    assert_eq!(
        text.matches("[Sambl] 6 messages arrived").count(),
        1,
        "one digest: {text:?}"
    );
    assert!(
        !text.contains("[Sambl message "),
        "no message typed on its own: {text:?}"
    );
    let at: Vec<usize> = ids
        .iter()
        .map(|id| text.find(id.as_str()).unwrap_or(usize::MAX))
        .collect();
    assert!(
        at.windows(2).all(|pair| pair[0] < pair[1]),
        "every message, oldest first: {text:?}"
    );
    assert!(text.contains("sambl message show"), "{text:?}");
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageDelivered { .. })),
        6
    );
}

/// A message queued for a pane that is gone is given up once, so restart
/// notices stop listing it ("still waits for pane pane-attempt-183979"
/// for a week); one for a live pane stays queued.
#[test]
fn queued_messages_for_a_pane_that_is_gone_expire() {
    let mut f = Fixture::new("expire");
    let run = f.plan("repo");
    f.spawn(&run, "pane-kept", "omp");
    let gone = f.message(&run, "tester", "user", "for a pane that is gone");
    let kept = f.message(&run, "tester", "user", "for a live pane");
    for (id, pane) in [(&gone, "pane-gone"), (&kept, "pane-kept")] {
        f.daemon
            .journal
            .append(&Event::MessageQueued {
                message_id: id.clone(),
                pane_id: PaneId(pane.into()),
            })
            .unwrap();
    }
    f.daemon.sleep.pending = None;
    let now = f.now();
    let seqs = f.daemon.expire_queued_messages(now).unwrap();
    assert_eq!(seqs.len(), 1);
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageDiscarded { .. })),
        1
    );
    let pending: Vec<String> = f
        .daemon
        .pending()
        .unwrap()
        .iter()
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(pending, vec![kept.clone()]);
    let messages = f.daemon.snapshot().unwrap().messages;
    let queued_for = |id: &str| {
        messages
            .iter()
            .find(|message| message.id == id)
            .unwrap()
            .queued_for
            .clone()
    };
    assert_eq!(queued_for(&gone), None);
    assert_eq!(queued_for(&kept), Some(PaneId("pane-kept".into())));
    // Swept at most once a minute.
    f.daemon
        .journal
        .append(&Event::MessageQueued {
            message_id: gone.clone(),
            pane_id: PaneId("pane-gone".into()),
        })
        .unwrap();
    f.daemon.sleep.pending = None;
    assert!(f
        .daemon
        .expire_queued_messages(now + 1_000)
        .unwrap()
        .is_empty());
    assert_eq!(
        f.daemon.expire_queued_messages(now + 60_000).unwrap().len(),
        1
    );
}

#[test]
fn digest_text_lists_at_most_twenty_and_counts_the_rest() {
    let message = |n: usize| OrchestrationMessage {
        id: format!("message-{n}"),
        run_id: RunId("run-1".into()),
        from: "agent-w".into(),
        to: "orchestrator".into(),
        message_type: "worker_done".into(),
        subject: String::new(),
        body: format!("\n  first line {n}\nsecond line"),
        stage_id: None,
        attempt_id: None,
        created_at: "1".into(),
        attention_id: None,
        queued_for: None,
        delivered_at: None,
        undeliverable: None,
        route: None,
    };
    let messages: Vec<OrchestrationMessage> = (1..=25).map(message).collect();
    let text = crate::sleep::digest_text(&messages, &AgentId("agent-o".into()));
    assert!(text.starts_with("[Sambl] 25 messages arrived"), "{text}");
    assert!(
        text.contains("\n- message-1 worker_done from agent-w: first line 1"),
        "{text}"
    );
    assert!(text.contains("message-20 "), "{text}");
    assert!(!text.contains("message-21 "), "{text}");
    assert!(text.ends_with("\n…and 5 more."), "{text}");
    assert!(text.contains("sambl message list --to agent-o"), "{text}");
}

#[test]
fn restart_wakes_only_running_workers_and_panes_with_messages_two_at_a_time() {
    let mut f = Fixture::new("restart");
    let busy = f.plan("busy");
    let idle = f.plan("idle");
    let worker_a = journal_worker(&mut f, &busy, 1);
    let worker_b = journal_worker(&mut f, &busy, 2);
    let orchestrator = f.spawn(&busy, "pane-busy-orch", "orchestrator");
    f.wait_for_output(&orchestrator);
    f.omp_session("pane-busy-orch", "01a0dcf9-4444-4444-8444-444444444444");
    let quiet = f.spawn(&idle, "pane-idle-orch", "orchestrator");
    f.wait_for_output(&quiet);
    f.omp_session("pane-idle-orch", "01a0dcf9-5555-4555-8555-555555555555");
    f.spawn(&idle, "pane-idle-helper", "omp");
    f.daemon.pump_wakes().unwrap(); // saves screens
                                    // The busy plan's orchestrator was asleep with a report queued for it.
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-busy-orch".into()),
        })
        .unwrap();
    let queued = f.message(&busy, "agent-worker", "orchestrator", "stage one finished");

    f.restart();
    f.daemon.set_wake_tuning(WakeTuning {
        ready_quiet_ms: 60_000,
        ready_box_ms: 60_000,
        ..tuning()
    });
    let snapshot = f.daemon.snapshot().unwrap();
    assert!(snapshot.agents.is_empty(), "nothing relaunched at open");
    for pane in &snapshot.panes {
        let sleep = pane
            .sleeping
            .as_ref()
            .unwrap_or_else(|| panic!("{} asleep", pane.id.0));
        if pane.id.0 != "pane-busy-orch" {
            assert_eq!(sleep.reason, SleepReason::Restart);
        }
    }
    // Another report arrives before anything is awake.
    let done = f.message(&busy, "agent-worker", "orchestrator", "stage two finished");
    assert!(
        f.sleep_of("pane-idle-orch")
            .unwrap()
            .screen
            .contains("sambl fake omp"),
        "the saved screen comes back"
    );
    assert_eq!(f.daemon.wakes_in_flight(), (3, 0));

    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (2, 1), "one at a time...");
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (2, 1), "...with a stagger");
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (1, 2));
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (1, 2), "at most two waking");
    let live = |f: &Fixture| f.daemon.snapshot().unwrap().agents.len();
    assert_eq!(live(&f), 2);

    f.advance(5_000);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (0, 1), "a slot freed up");
    assert_eq!(live(&f), 3);
    for pane in [&worker_a, &worker_b] {
        assert!(f.agent_in(&pane.0).is_some(), "{} relaunched", pane.0);
    }
    let attempts = f.daemon.snapshot().unwrap().attempts;
    for attempt in &attempts {
        assert_eq!(attempt.status, AttemptStatus::Running, "same attempt");
        assert!(attempt
            .agent_id
            .as_ref()
            .is_some_and(|agent| f.daemon.live_pty(agent).is_some()));
    }
    assert!(
        f.agent_in("pane-busy-orch").is_some(),
        "woken for its message"
    );
    for pane in ["pane-idle-orch", "pane-idle-helper"] {
        assert!(f.sleep_of(pane).is_some(), "{pane} stays asleep");
    }
    // Typed once the woken agent drew its input box (real time).
    let delivered = |f: &Fixture| {
        let messages = f.daemon.snapshot().unwrap().messages;
        [&queued, &done].iter().all(|id| {
            messages
                .iter()
                .any(|message| message.id == **id && message.delivered_at.is_some())
        })
    };
    for _ in 0..400 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
        if delivered(&f) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(delivered(&f), "both reports typed");
}

#[test]
fn workers_of_running_attempts_refuse_sleep_and_never_idle_sleep() {
    let mut f = Fixture::new("worker");
    let plan = f.plan("plan");
    let (_, pane) = running_attempt(&mut f, &plan, 1);
    let worker = f.spawn(&plan, &pane.0, "worker · work 1");
    let refused = f
        .daemon
        .execute(Command::PaneSleep {
            pane_id: pane.clone(),
        })
        .unwrap_err();
    assert!(refused.to_string().contains("runs the worker"), "{refused}");
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: plan,
            archived: true,
        })
        .unwrap();
    f.advance(24 * 60 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert!(f.daemon.live_pty(&worker).is_some());
    assert!(f.sleep_of(&pane.0).is_none());
}

/// A Claude Code pane (the bare name launches the test fake).
fn spawn_cli(f: &mut Fixture, plan: &RunId, pane: &str, binary: &Path) -> AgentId {
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: plan.clone(),
            pane_id: PaneId(pane.into()),
            profile: AgentProfile {
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                name: "agent".into(),
                binary: binary.to_string_lossy().into_owned(),
                args: Vec::new(),
                profile: String::new(),
                native_session: None,
                claude_account: None,
                claude_fork_from: None,
            },
        })
        .unwrap();
    f.agent_in(pane).expect("spawned agent is live")
}

/// The screen of `agent`'s pane is now `screen` (Claude Code's, drawn over
/// what the fake printed).
fn show(f: &Fixture, agent: &AgentId, screen: &str) {
    let bytes = format!("\x1b[2J\x1b[H{}", screen.replace('\n', "\r\n")).into_bytes();
    let mut ring = f.daemon.rings[&agent.0].lock().unwrap();
    ring.bytes.extend(&bytes);
    ring.end += bytes.len() as u64;
}

/// A Claude Code 2.1.283 screen whose input box holds `typed`.
fn claude_box(conversation: &str, typed: &str) -> String {
    let rule = "\u{2500}".repeat(70);
    format!("{conversation}\n\n{rule}\n\u{276F} {typed}\n{rule}\n  \u{23F5}\u{23F5} auto mode on (shift+tab to cycle)\n")
}

const CONFIRMED: &str = "[Sambl message message-7] note from tester: hi";

/// A Claude Code pane owed a confirming submit key for [`CONFIRMED`], and
/// what is typed into it from now on.
fn owed_confirm(f: &mut Fixture, tag: &str) -> (AgentId, Typed) {
    let plan = f.plan(tag);
    let agent = spawn_cli(f, &plan, "pane-orch", Path::new("claude"));
    f.wait_for_input_box(&agent);
    let typed = f.typed(&agent);
    // As `Daemon::submit` records it after typing into a Claude pane.
    f.daemon.sleep.confirm.insert(
        "pane-orch".into(),
        crate::deliver::Confirm::new(&agent, f.now(), CONFIRMED, false),
    );
    (agent, typed)
}

#[test]
fn a_confirm_submits_again_while_the_text_stays_in_claudes_input_box() {
    let mut f = Fixture::new("confirm-again");
    let (agent, typed) = owed_confirm(&mut f, "plan");
    // Claude dropped the submit key: the text still sits in its box.
    show(&f, &agent, &claude_box(" Claude Code v2.1.283", CONFIRMED));
    f.daemon.pump_wakes().unwrap();
    assert_eq!(typed.text(), "", "not before the pause");
    f.advance(50);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(typed.text(), "\r", "the confirming CR");
    // Dropped again.
    f.daemon.pump_wakes().unwrap();
    assert_eq!(typed.text(), "\r", "not before the pause");
    f.advance(50);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(typed.text(), "\r\r", "submitted again");
    // Now it went: echoed above an empty box.
    let echoed = format!(" Claude Code v2.1.283\n\n\u{276F} {CONFIRMED}\n\n\u{25CF} Hello.");
    show(&f, &agent, &claude_box(&echoed, ""));
    for _ in 0..3 {
        f.advance(50);
        f.daemon.pump_wakes().unwrap();
    }
    assert_eq!(typed.text(), "\r\r", "no more once it is gone");
    assert!(f.daemon.sleep.confirm.is_empty());
}

#[test]
fn a_confirm_gives_up_on_text_stuck_in_claudes_input_box() {
    let mut f = Fixture::new("confirm-stuck");
    let (agent, typed) = owed_confirm(&mut f, "plan");
    for _ in 0..8 {
        f.advance(50);
        show(&f, &agent, &claude_box(" Claude Code v2.1.283", CONFIRMED));
        f.daemon.pump_wakes().unwrap();
    }
    assert_eq!(typed.text(), "\r\r\r\r", "the confirming CR and three more");
    assert!(f.daemon.sleep.confirm.is_empty());
}

#[test]
fn a_confirming_submit_key_is_not_sent_into_an_empty_input_box() {
    let mut f = Fixture::new("confirm");
    let plan = f.plan("plan");
    let agent = spawn_cli(&mut f, &plan, "pane-orch", Path::new("claude"));
    f.wait_for_input_box(&agent);
    let typed = f.typed(&agent);
    // Owed after a submit Claude took at once: its box is empty again.
    f.daemon.sleep.confirm.insert(
        "pane-orch".into(),
        crate::deliver::Confirm::new(&agent, f.now(), "hello", false),
    );
    f.daemon.pump_wakes().unwrap();
    f.advance(5_000);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(typed.text(), "", "no lone CR into an empty box");
    assert!(f.daemon.sleep.confirm.is_empty(), "settled");
}

#[test]
fn a_session_send_waits_for_the_input_box_and_types_once() {
    let mut f = Fixture::new("confirm-send");
    let plan = f.plan("plan");
    let agent = spawn_cli(&mut f, &plan, "pane-claude", Path::new("claude"));
    let omp = f.omp.clone();
    let other = spawn_cli(&mut f, &plan, "pane-omp", &omp);
    for agent_id in [&agent, &other] {
        f.wait_for_input_box(agent_id);
    }
    let (typed, typed_omp) = (f.typed(&agent), f.typed(&other));
    for agent_id in [&agent, &other] {
        f.daemon
            .execute(Command::SessionSend {
                agent_id: agent_id.clone(),
                text: "hello".into(),
                trace_id: "t".into(),
                raw: false,
            })
            .unwrap();
    }
    assert_eq!(
        typed.text(),
        "\x1b[200~hello\x1b[201~\r",
        "the text as one paste, then its submit key"
    );
    assert_eq!(typed_omp.text(), "hello\r\n", "omp submits on CRLF");
    f.advance(50);
    f.daemon.pump_wakes().unwrap();
    f.advance(5_000);
    f.daemon.pump_wakes().unwrap();
    f.advance(200);
    f.daemon.pump_wakes().unwrap();
    // The fake never saw the text (the test took it), so its box is empty:
    // no confirming key is owed into it. Nor did its submit show within
    // the grace: the line is typed again, whole, after the delivery gap
    // (stage "Daemon messages marked delivered but lost").
    assert_eq!(typed.text(), "\x1b[200~hello\x1b[201~\r".repeat(2));
    assert_eq!(typed_omp.text(), "hello\r\n");
}

/// A worker pane of a running attempt whose agent is the fake omp, with an
/// omp conversation to resume.
fn omp_worker(f: &mut Fixture, run_id: &RunId, n: u32, session: &str) -> (String, PaneId) {
    let (attempt, pane) = running_attempt(f, run_id, n);
    let agent = f.spawn(run_id, &pane.0, &format!("worker · work {n}"));
    f.wait_for_output(&agent);
    f.omp_session(&pane.0, session);
    (attempt, pane)
}

/// Say the daemon was last alive `minutes` ago, then restart it.
fn restart_after_down(f: &mut Fixture, minutes: u64) {
    f.daemon
        .journal
        .set_alive_at(Daemon::now_millis() - minutes * MINUTE)
        .unwrap();
    f.restart();
}

/// Pump until woken agents are ready and what they are owed is typed.
/// Each step first waits (real time, up to 10 s in all) for the agents
/// still waking or owed a restart notice to draw their input box: under a
/// loaded full suite a resumed fake omp drew it after the last step, and
/// the agent got nothing typed but its cursor position reply.
fn settle(f: &mut Fixture) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    for _ in 0..8 {
        while std::time::Instant::now() < deadline && f.owed_agent_without_input_box() {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
        // Woken agents draw their input box in real time.
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn restart_notices(f: &Fixture) -> Vec<OrchestrationMessage> {
    f.daemon
        .snapshot()
        .unwrap()
        .messages
        .into_iter()
        .filter(|message| message.message_type == "daemon_restarted")
        .collect()
}

#[test]
fn a_resumed_worker_gets_one_restart_notice_and_messages_to_its_old_id_reach_it() {
    let mut f = Fixture::new("notice-worker");
    let plan = f.plan("plan");
    let (attempt, pane) = omp_worker(&mut f, &plan, 1, "01a0dcf9-8888-4888-8888-888888888888");
    let old = f.agent_in(&pane.0).unwrap();
    let cwd = f.pane(&pane.0).restart.unwrap().cwd;

    restart_after_down(&mut f, 7);
    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in(&pane.0).expect("worker resumed");
    assert_ne!(agent, old);
    assert_eq!(
        f.events(|event| matches!(event, Event::PaneWoken { fresh: false, .. })),
        1,
        "resumed, not started fresh"
    );
    let typed = f.typed(&agent);
    f.daemon.pump_wakes().unwrap();
    assert!(typed.text().is_empty(), "nothing before it is ready");

    settle(&mut f);
    let text = typed.text();
    assert_eq!(
        text.matches("Sambl daemon restarted at ").count(),
        1,
        "{text:?}"
    );
    for part in [
        " UTC (down 7 min). ".to_string(),
        format!("Your agent ID is now {}.", agent.0),
        format!("Attempt {attempt} of stage 'work 1' is still running in {cwd}."),
        "run git status, re-run any interrupted command".into(),
        format!("sambl worker done --attempt {attempt}"),
    ] {
        assert!(text.contains(&part), "{part:?} in {text:?}");
    }
    let notices = restart_notices(&f);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].from, "daemon");
    assert_eq!(notices[0].to, agent.0);
    assert_eq!(notices[0].attempt_id.as_deref(), Some(attempt.as_str()));
    assert!(notices[0].delivered_at.is_some());

    // A message to the ID the worker had before the restart reaches the
    // agent now running the attempt.
    let routed = f.message(&plan, "agent-orchestrator", &old.0, "rebase first");
    assert!(
        typed.text().contains(&format!("[Sambl message {routed}]")),
        "{:?}",
        typed.text()
    );

    settle(&mut f);
    assert_eq!(
        typed.text().matches("Sambl daemon restarted at ").count(),
        1,
        "exactly once"
    );
    assert_eq!(restart_notices(&f).len(), 1);
    let attempts = f.daemon.snapshot().unwrap().attempts;
    assert_eq!(attempts[0].status, AttemptStatus::Running);
    assert_eq!(attempts[0].agent_id.as_ref(), Some(&agent));
}

#[test]
fn a_resumed_orchestrator_hears_what_changed_before_its_queued_messages_once_per_restart() {
    let mut f = Fixture::new("notice-orch");
    let plan = f.plan("plan");
    let orchestrator = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&orchestrator);
    f.omp_session("pane-orch", "01a0dcf9-9999-4999-8999-999999999999");
    // A worker without a conversation: it starts fresh after the restart.
    let worker = journal_worker(&mut f, &plan, 1);
    // An agent pane that cannot resume, so a message to it keeps waiting.
    let helper = f.spawn(&plan, "pane-helper", "omp");
    f.wait_for_output(&helper);
    f.daemon.pump_wakes().unwrap(); // saves screens

    restart_after_down(&mut f, 3);
    let attempt = f.daemon.snapshot().unwrap().attempts[0].clone();
    f.daemon
        .journal
        .append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: "attention-disk".into(),
                label: "Disk almost full".into(),
                run_id: Some(plan.clone()),
                ..Default::default()
            },
        })
        .unwrap();
    let stuck = f.message(&plan, "agent-orchestrator", &helper.0, "stop");
    let report = f.message(&plan, "agent-worker", "orchestrator", "stage one finished");

    // The worker first, then the orchestrator its message woke.
    f.daemon.pump_wakes().unwrap();
    assert!(f.agent_in(&worker.0).is_some());
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in("pane-orch").expect("woken for its message");
    let typed = f.typed(&agent);
    settle(&mut f);

    let text = typed.text();
    let notice = text
        .find("Sambl daemon restarted at ")
        .unwrap_or_else(|| panic!("{text:?}"));
    let message = text
        .find(&format!("[Sambl message {report}]"))
        .unwrap_or_else(|| panic!("{text:?}"));
    assert!(notice < message, "the notice goes first: {text:?}");
    assert_eq!(text.matches("Sambl daemon restarted at ").count(), 1);
    for part in [
        "(down 3 min)".to_string(),
        format!("Your agent ID is now {}.", agent.0),
        "Messages to your old agent ID still reach you here.".into(),
        "Since the restart:".into(),
        format!(
            "Attempt {} of stage 'work 1' restarted (started fresh in its checkout)",
            attempt.id
        ),
        "Needs attention: Disk almost full".into(),
        "1 message queued for you follows this notice.".into(),
    ] {
        assert!(text.contains(&part), "{part:?} in {text:?}");
    }
    // Messages waiting for other panes are never typed in as a list: it
    // came back into the orchestrator's input at every restart.
    assert!(!text.contains(&stuck), "{text:?}");
    assert!(!text.contains("still waits for pane"), "{text:?}");
    assert!(!text.contains("Messages not delivered yet"), "{text:?}");

    // Asleep and woken again by a message: no second notice.
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    let later = f.message(&plan, "agent-worker", "orchestrator", "stage two finished");
    f.advance(5_000);
    f.daemon.pump_wakes().unwrap();
    let again = f.agent_in("pane-orch").expect("woken again");
    let typed = f.typed(&again);
    settle(&mut f);
    let text = typed.text();
    assert!(
        text.contains(&format!("[Sambl message {later}]")),
        "{text:?}"
    );
    assert!(!text.contains("Sambl daemon restarted"), "{text:?}");
    assert_eq!(restart_notices(&f).len(), 1);
}

#[test]
fn a_worker_that_cannot_resume_starts_fresh_in_the_same_attempt_and_checkout() {
    let mut f = Fixture::new("notice-fresh");
    let plan = f.plan("plan");
    let (attempt, pane) = omp_worker(&mut f, &plan, 1, "01a0dcf9-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
    let cwd = f.pane(&pane.0).restart.unwrap().cwd;
    // Two conversations in its session directory: ambiguous, no resume.
    let dir = f.daemon.pane_session_dir(&pane).unwrap().unwrap();
    std::fs::copy(dir.join("conversation.jsonl"), dir.join("other.jsonl")).unwrap();

    f.restart();
    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in(&pane.0).expect("started fresh, not failed");
    let snapshot = f.daemon.snapshot().unwrap();
    assert_eq!(snapshot.attempts.len(), 1, "no new attempt");
    assert_eq!(snapshot.attempts[0].id, attempt);
    assert_eq!(snapshot.attempts[0].status, AttemptStatus::Running);
    assert_eq!(snapshot.attempts[0].agent_id.as_ref(), Some(&agent));
    assert_eq!(f.pane(&pane.0).restart.unwrap().cwd, cwd, "same checkout");
    assert_eq!(
        f.events(|event| matches!(event, Event::PaneWoken { fresh: true, .. })),
        1
    );
    // The old conversations moved aside, never deleted.
    let retired = std::fs::read_dir(dir.parent().unwrap())
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().contains(".retired-"));
    assert!(retired);
    // A fresh start gets its brief, not a restart notice.
    settle(&mut f);
    assert!(restart_notices(&f).is_empty());

    let attempt = snapshot.attempts[0].clone();
    let stage = f
        .daemon
        .stage_for_run(&attempt.run_id, &attempt.stage_id)
        .unwrap();
    let profile = f.pane(&pane.0).restart.unwrap().profile;
    let argv = f
        .daemon
        .fresh_worker_argv(&attempt, &stage, &profile)
        .unwrap();
    let brief = argv.last().unwrap();
    assert!(brief.starts_with(&format!("You are Sambl worker {}", attempt.id)));
    assert!(brief.ends_with(crate::restart_notice::INTERRUPTED_BRIEF));
}

#[test]
fn a_resumed_worker_that_dies_before_it_is_ready_starts_fresh() {
    let mut f = Fixture::new("notice-died");
    let plan = f.plan("plan");
    let (attempt, pane) = omp_worker(&mut f, &plan, 1, "01a0dcf9-bbbb-4bbb-8bbb-bbbbbbbbbbbb");

    f.restart();
    f.daemon.pump_wakes().unwrap();
    let resumed = f.agent_in(&pane.0).expect("resumed");
    let pid = f.daemon.ptys[&resumed.0]
        .child
        .lock()
        .unwrap()
        .process_id()
        .unwrap();
    sambl_natives::kill_tree(pid).unwrap();
    for _ in 0..200 {
        if f.daemon.live_pty(&resumed).is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    f.daemon.poll_exits().unwrap();

    let fresh = f.agent_in(&pane.0).expect("started fresh");
    assert_ne!(fresh, resumed);
    let attempts = f.daemon.snapshot().unwrap().attempts;
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].id, attempt);
    assert_eq!(attempts[0].status, AttemptStatus::Running);
    assert_eq!(attempts[0].agent_id.as_ref(), Some(&fresh));
    settle(&mut f);
    assert!(
        restart_notices(&f).is_empty(),
        "owed to the dead resume only"
    );

    // Once ready, a worker's exit fails its attempt as before.
    let pid = f.daemon.ptys[&fresh.0]
        .child
        .lock()
        .unwrap()
        .process_id()
        .unwrap();
    sambl_natives::kill_tree(pid).unwrap();
    for _ in 0..200 {
        if f.daemon.live_pty(&fresh).is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    f.daemon.poll_exits().unwrap();
    assert_eq!(
        f.daemon.snapshot().unwrap().attempts[0].status,
        AttemptStatus::Failed
    );
}

#[test]
fn restart_notice_header_reads_the_clock_and_downtime() {
    use crate::restart_notice::{notice_header, OwedNotice};
    let notice = |down_ms| OwedNotice {
        agent_id: AgentId("agent-9".into()),
        attempt_id: None,
        // 1970-01-02 13:05:20 UTC
        restarted_at: (24 * 60 + 13 * 60 + 5) * MINUTE + 20_000,
        down_ms,
        journaled: false,
    };
    assert_eq!(
        notice_header(&notice(Some(12 * MINUTE + 10_000))),
        "Sambl daemon restarted at 13:05 UTC (down 12 min). Your agent ID is now agent-9."
    );
    assert_eq!(
        notice_header(&notice(Some(20_000))),
        "Sambl daemon restarted at 13:05 UTC (down under a minute). Your agent ID is now agent-9."
    );
    assert_eq!(
        notice_header(&notice(None)),
        "Sambl daemon restarted at 13:05 UTC. Your agent ID is now agent-9."
    );
}

/// A pane writer that refuses every write, like the pipe of an agent
/// that is going away.
struct Refusing;

impl std::io::Write for Refusing {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("pipe closed"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Make `agent`'s pane refuse writes; returns its real writer.
fn refuse_writes(f: &Fixture, agent: &AgentId) -> Box<dyn std::io::Write + Send> {
    std::mem::replace(
        &mut *f.daemon.ptys[&agent.0].write.lock().unwrap(),
        Box::new(Refusing),
    )
}

/// Record what is typed into `agent`'s pane from now on, instead of `real`.
fn record_writes(f: &Fixture, agent: &AgentId, real: Box<dyn std::io::Write + Send>) -> Typed {
    let typed = Typed::default();
    *typed.1.lock().unwrap() = Some(real);
    *f.daemon.ptys[&agent.0].write.lock().unwrap() = Box::new(typed.clone());
    typed
}

#[test]
fn a_message_whose_write_fails_is_queued_again_and_typed_once_later() {
    let mut f = Fixture::new("write-fails");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-helper", "helper");
    f.wait_for_input_box(&agent);
    let real = refuse_writes(&f, &agent);
    let id = f.message(&plan, "tester", &agent.0, "after a failed write");
    let message = |f: &Fixture| {
        f.daemon
            .snapshot()
            .unwrap()
            .messages
            .into_iter()
            .find(|message| message.id == id)
            .unwrap()
    };
    // Journaled as delivered just before the write, then queued again.
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageDelivered { .. })),
        1
    );
    assert_eq!(message(&f).queued_for, Some(PaneId("pane-helper".into())));
    assert!(
        message(&f).delivered_at.is_none(),
        "not delivered after all"
    );
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    assert!(message(&f).delivered_at.is_none(), "still refused");

    let typed = record_writes(&f, &agent, real);
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    assert!(message(&f).delivered_at.is_some());
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    let text = typed.text();
    assert_eq!(
        text.matches(&format!("[Sambl message {id}]")).count(),
        1,
        "{text:?}"
    );

    // After a restart the journal says it was delivered: never typed again.
    f.restart();
    assert!(message(&f).delivered_at.is_some());
    assert!(!f
        .daemon
        .has_pending_for(&PaneId("pane-helper".into()))
        .unwrap());
}

#[test]
fn a_restart_notice_whose_write_fails_stays_owed() {
    let mut f = Fixture::new("notice-fails");
    let plan = f.plan("plan");
    let (_, pane) = omp_worker(&mut f, &plan, 1, "01a0dcf9-7777-4777-8777-777777777777");
    restart_after_down(&mut f, 3);
    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in(&pane.0).expect("worker resumed");
    f.wait_for_input_box(&agent);
    let real = refuse_writes(&f, &agent);
    settle(&mut f);
    assert!(restart_notices(&f).is_empty(), "nothing recorded as told");
    assert!(f.daemon.sleep.notices.contains_key(&pane.0), "still owed");

    let typed = record_writes(&f, &agent, real);
    settle(&mut f);
    assert_eq!(restart_notices(&f).len(), 1);
    assert_eq!(
        typed.text().matches("Sambl daemon restarted at ").count(),
        1,
        "{:?}",
        typed.text()
    );
}

fn waiting_item(f: &Fixture, pane: &str) -> Option<AttentionItem> {
    f.daemon
        .attention()
        .unwrap()
        .into_iter()
        .find(|item| item.id == messages_waiting_attention_id(&PaneId(pane.into())))
}

/// An archived plan's panes are not woken for messages, neither when one
/// arrives nor after a restart: the messages wait, an attention item counts
/// them, and restoring the plan wakes the pane, which then gets them.
#[test]
fn messages_to_an_archived_plan_wait_with_an_item_until_it_is_restored() {
    let mut f = Fixture::new("archived-msg");
    let plan = f.plan("plan");
    let old = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&old);
    f.omp_session("pane-orch", "01a0dcf9-6666-4666-8666-666666666666");
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: plan.clone(),
            archived: true,
        })
        .unwrap();

    // The user's own messages wait there (an agent's go to the
    // Coordinator, see below).
    let first = f.message(&plan, "user", "orchestrator", "first report");
    assert_eq!(f.daemon.wakes_in_flight(), (0, 0), "not woken");
    let item = waiting_item(&f, "pane-orch").expect("the waiting message shows");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_MESSAGES_WAITING));
    assert_eq!(item.run_id.as_ref(), Some(&plan));
    assert!(
        item.label.starts_with("1 message waits for orchestrator"),
        "{}",
        item.label
    );
    assert!(
        item.label.contains("its plan is archived"),
        "{}",
        item.label
    );
    let second = f.message(&plan, "user", &old.0, "second report");
    let item = waiting_item(&f, "pane-orch").unwrap();
    assert!(item.label.starts_with("2 messages wait"), "{}", item.label);

    f.restart();
    assert_eq!(
        f.daemon.wakes_in_flight(),
        (0, 0),
        "not woken after a restart"
    );
    f.daemon.pump_wakes().unwrap();
    assert!(f.agent_in("pane-orch").is_none());
    assert!(waiting_item(&f, "pane-orch").is_some());

    f.daemon
        .execute(Command::RunSetArchived {
            run_id: plan.clone(),
            archived: false,
        })
        .unwrap();
    assert!(
        waiting_item(&f, "pane-orch").is_none(),
        "cleared on restore"
    );
    assert_eq!(f.daemon.wakes_in_flight(), (1, 0), "restoring wakes it");
    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in("pane-orch").expect("woken");
    f.wait_for_input_box(&agent);
    let delivered = |f: &Fixture| {
        let messages = f.daemon.snapshot().unwrap().messages;
        [&first, &second].iter().all(|id| {
            messages
                .iter()
                .any(|message| message.id == **id && message.delivered_at.is_some())
        })
    };
    for _ in 0..400 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
        if delivered(&f) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(delivered(&f), "both reports typed after the wake");
}

/// A pane that cannot resume collects messages with an attention item, also
/// across a restart (which no longer tries, and fails, to wake it); a new
/// conversation in it clears the item.
#[test]
fn messages_for_a_pane_that_cannot_resume_raise_an_item() {
    let mut f = Fixture::new("cannot-msg");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&agent);
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    assert!(f.sleep_of("pane-orch").unwrap().cannot_resume.is_some());

    f.message(&plan, "agent-worker", "orchestrator", "stage finished");
    assert_eq!(f.daemon.wakes_in_flight(), (0, 0));
    let item = waiting_item(&f, "pane-orch").expect("raised");
    assert!(item.label.contains("it cannot resume"), "{}", item.label);
    assert!(
        item.label.contains("Start a new conversation"),
        "{}",
        item.label
    );

    f.restart();
    assert_eq!(f.daemon.wakes_in_flight(), (0, 0), "no wake that must fail");
    f.daemon.pump_wakes().unwrap();
    assert_eq!(
        f.events(|event| matches!(event, Event::PaneWakeFailed { .. })),
        0
    );
    assert!(waiting_item(&f, "pane-orch").is_some());

    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-orch".into()),
            fresh: true,
        })
        .unwrap();
    assert!(f.agent_in("pane-orch").is_some());
    assert!(
        waiting_item(&f, "pane-orch").is_none(),
        "cleared by the wake"
    );
}

/// A Claude Code pane that never took a prompt has no transcript: a new
/// conversation loses nothing, so messages wake it, also one an older
/// daemon recorded as unable to resume (orchestrators of plans made by
/// another agent collected messages nobody could deliver).
#[test]
fn a_claude_pane_without_a_transcript_wakes_fresh_for_messages() {
    let mut f = Fixture::new("claude-fresh");
    let plan = f.plan("plan");
    let pane = PaneId("pane-orch".into());
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: plan.clone(),
            pane_id: pane.clone(),
            profile: AgentProfile {
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                name: "orchestrator".into(),
                binary: "claude".into(),
                args: Vec::new(),
                profile: String::new(),
                native_session: None,
                claude_account: None,
                claude_fork_from: None,
            },
        })
        .unwrap();
    let agent = f.agent_in("pane-orch").expect("spawned agent is live");
    f.wait_for_output(&agent);
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: pane.clone(),
        })
        .unwrap();
    assert_eq!(f.sleep_of("pane-orch").unwrap().cannot_resume, None);

    f.daemon
        .journal
        .append(&Event::PaneWakeFailed {
            pane_id: pane.clone(),
            reason: "Claude Code never wrote a transcript for this pane".into(),
            at: f.now().to_string(),
        })
        .unwrap();
    f.message(&plan, "agent-worker", "orchestrator", "stage finished");
    assert!(waiting_item(&f, "pane-orch").is_none());
    assert_eq!(f.daemon.wakes_in_flight(), (1, 0), "the message wakes it");
    f.daemon.pump_wakes().unwrap();
    let woken = f.agent_in("pane-orch").expect("woken");
    assert_ne!(woken, agent);
    assert!(f.sleep_of("pane-orch").is_none());
}

/// A plan archived with its orchestrator asleep, for messages to it.
fn archived_orchestrator(f: &mut Fixture) -> (RunId, AgentId) {
    let plan = f.plan("archived");
    let old = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&old);
    f.omp_session("pane-orch", "01a0dcf9-6666-4666-8666-666666666666");
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: plan.clone(),
            archived: true,
        })
        .unwrap();
    assert!(f.sleep_of("pane-orch").is_some());
    (plan, old)
}

fn send(f: &mut Fixture, run_id: &RunId, from: &str, message_type: &str) -> String {
    f.daemon
        .execute(Command::MessageSend {
            run_id: run_id.clone(),
            from: from.into(),
            to: "orchestrator".into(),
            message_type: message_type.into(),
            subject: format!("{message_type} subject"),
            body: "body".into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        })
        .unwrap();
    // Not the last message: a reply to the sender may follow it.
    f.daemon
        .snapshot()
        .unwrap()
        .messages
        .into_iter()
        .rev()
        .find(|message| message.from == from && message.message_type == message_type)
        .unwrap()
        .id
}

/// Daemon notices for an archived plan's sleeping pane are not queued: no
/// item nobody can act on. A knowledge review is work: it waits.
#[test]
fn daemon_notices_to_an_archived_plan_are_not_queued_but_reviews_wait() {
    let mut f = Fixture::new("archived-notice");
    let (plan, _) = archived_orchestrator(&mut f);
    let notice = send(&mut f, &plan, "daemon", "plan_wait_released");
    assert!(waiting_item(&f, "pane-orch").is_none());
    let message = f.daemon.journal.message(&notice).unwrap().unwrap();
    assert_eq!(message.queued_for, None);

    send(&mut f, &plan, "daemon", "knowledge_review");
    let item = waiting_item(&f, "pane-orch").expect("the review waits");
    assert!(item.label.starts_with("1 message waits"), "{}", item.label);
}

/// An agent's message for an archived plan's sleeping pane is not queued
/// there: it goes to the workspace's Coordinator (ADR-008), and the sender
/// is told so by `message send`.
#[test]
fn an_agent_messaging_an_archived_plan_is_routed_to_the_coordinator() {
    let mut f = Fixture::new("archived-route");
    let (plan, _) = archived_orchestrator(&mut f);
    let active = f.plan("active");
    let sender = f.spawn(&active, "pane-sender", "worker");
    f.wait_for_output(&sender);

    send(&mut f, &plan, &sender.0, "worker_done");
    assert!(waiting_item(&f, "pane-orch").is_none());
    let original = f
        .daemon
        .snapshot()
        .unwrap()
        .messages
        .into_iter()
        .find(|message| message.from == sender.0 && message.route.is_none())
        .unwrap();
    let sent = original.id.clone();
    assert_eq!(original.queued_for, None);
    let why = original.undeliverable.clone().unwrap_or_default();
    assert!(
        why.starts_with("routed to role:coordinator as message-"),
        "{why}"
    );
    assert!(why.contains("is archived"), "{why}");
    assert_eq!(
        f.daemon.delivery(&sent).unwrap(),
        crate::messages::Delivery::Routed
    );
    let messages = f.daemon.snapshot().unwrap().messages;
    assert!(
        !messages
            .iter()
            .any(|message| message.message_type == "message_not_delivered"),
        "no bounce any more"
    );
    let copy = messages
        .iter()
        .find(|message| message.to == COORDINATOR_ROLE)
        .expect("a copy for the Coordinator");
    let route = copy.route.clone().unwrap();
    assert_eq!(route.routed_from.as_deref(), Some("orchestrator"));
    assert_eq!(route.original.as_deref(), Some(sent.as_str()));
    assert_eq!(route.hops, 1);
    assert_eq!(copy.from, sender.0);
    assert_eq!(copy.run_id, plan);
    assert!(copy
        .queued_for
        .as_ref()
        .is_some_and(|pane| pane.0.starts_with(ROLE_PANE_PREFIX)));
}

/// Dismissing a `messages-waiting` item discards its messages: they are
/// never typed in, also not after a restart or once the plan is restored.
#[test]
fn dismissing_messages_waiting_discards_the_messages() {
    let mut f = Fixture::new("archived-discard");
    let (plan, _) = archived_orchestrator(&mut f);
    f.message(&plan, "user", "orchestrator", "from the user");
    let item = waiting_item(&f, "pane-orch").expect("the user's message waits");
    f.daemon
        .execute(Command::AttentionDismiss { id: item.id })
        .unwrap();
    assert!(waiting_item(&f, "pane-orch").is_none());
    assert!(!f
        .daemon
        .has_pending_for(&PaneId("pane-orch".into()))
        .unwrap());
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageDiscarded { .. })),
        1
    );

    f.restart();
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: plan,
            archived: false,
        })
        .unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (0, 0), "nothing to wake for");
    assert!(waiting_item(&f, "pane-orch").is_none());
}

/// End attempt `n` of `run_id` (from [`running_attempt`]) as succeeded;
/// its stage stays open.
fn end_attempt(f: &mut Fixture, run_id: &RunId, n: u32) -> String {
    let attempt_id = format!("attempt-{}-{n}", run_id.0);
    f.daemon
        .journal
        .append(&Event::AttemptFinished {
            attempt_id: attempt_id.clone(),
            status: AttemptStatus::Succeeded,
            finished_at: "2".into(),
            exit_reason: None,
        })
        .unwrap();
    attempt_id
}

/// Mark stage `n` of `run_id` (from [`running_attempt`]) done.
fn stage_done(f: &mut Fixture, run_id: &RunId, n: u32) {
    f.daemon
        .journal
        .append(&Event::StageUpdated {
            run_id: run_id.clone(),
            stage_id: StageId(format!("stage-{}-{n}", run_id.0)),
            status: StageStatus::Done,
            progress: 1.0,
            done_items: 1,
            total_items: 1,
        })
        .unwrap();
}

/// End attempt `n` of `run_id` as succeeded, and its stage done.
fn finish_attempt(f: &mut Fixture, run_id: &RunId, n: u32) -> String {
    let attempt_id = end_attempt(f, run_id, n);
    stage_done(f, run_id, n);
    attempt_id
}

fn message_by_id(f: &Fixture, id: &str) -> OrchestrationMessage {
    f.daemon.journal.message(id).unwrap().unwrap()
}

/// A message to a worker whose attempt ended, with no newer attempt of its
/// stage, never waits: it is archived as undeliverable, kept in the history.
#[test]
fn a_message_to_a_finished_worker_is_archived_as_undeliverable() {
    let mut f = Fixture::new("undeliverable-send");
    let plan = f.plan("plan");
    let pane = journal_worker(&mut f, &plan, 1);
    let attempt = finish_attempt(&mut f, &plan, 1);
    let sent = f.message(
        &plan,
        "agent-orchestrator",
        &format!("agent-{attempt}"),
        "rebase",
    );
    let message = message_by_id(&f, &sent);
    assert_eq!(
        message.undeliverable.as_deref(),
        Some(format!("recipient finished ({attempt} succeeded)").as_str())
    );
    assert!(message.queued_for.is_none() && message.delivered_at.is_none());
    assert!(!f.daemon.has_pending_for(&pane).unwrap());
    assert_eq!(f.daemon.wakes_in_flight(), (0, 0), "nothing woken for it");
    assert_eq!(
        f.events(|event| matches!(
            event,
            Event::MessageDiscarded {
                reason: Some(_),
                ..
            }
        )),
        1
    );

    // One queued while it ran is archived once its attempt ended.
    let (running, waiting) = running_attempt(&mut f, &plan, 2);
    let queued = f.message(
        &plan,
        "agent-orchestrator",
        &format!("agent-{running}"),
        "wait",
    );
    let message = message_by_id(&f, &queued);
    let pane = Pane {
        id: waiting.clone(),
        run_id: plan.clone(),
        title: "worker · work 2".into(),
        restart: None,
        sleeping: None,
        trust_accepted: None,
        usage_limit: None,
        account_move: None,
    };
    f.daemon.queue_message(&message, &pane).unwrap();
    f.daemon.pump_wakes().unwrap();
    assert!(f.daemon.has_pending_for(&waiting).unwrap(), "still running");
    // Its attempt ended but its stage is open (a retry may come): it waits.
    end_attempt(&mut f, &plan, 2);
    f.daemon.pump_wakes().unwrap();
    assert!(
        f.daemon.has_pending_for(&waiting).unwrap(),
        "stage still open"
    );
    stage_done(&mut f, &plan, 2);
    f.daemon.pump_wakes().unwrap();
    assert!(!f.daemon.has_pending_for(&waiting).unwrap());
    let message = message_by_id(&f, &queued);
    assert!(message.queued_for.is_none());
    assert_eq!(
        message.undeliverable.as_deref(),
        Some(format!("recipient finished ({running} succeeded)").as_str())
    );
}

/// A message to a worker whose attempt ended goes to the newer attempt of
/// its stage: sent now, or queued for the old pane before it ended.
#[test]
fn a_message_to_a_finished_worker_goes_to_its_stages_newer_attempt() {
    let mut f = Fixture::new("undeliverable-moved");
    let plan = f.plan("plan");
    let old_pane = journal_worker(&mut f, &plan, 1);
    let old = finish_attempt(&mut f, &plan, 1);
    let old_agent = format!("agent-{old}");
    let newer = f.spawn(&plan, "pane-attempt-newer", "worker · work 1");
    f.wait_for_input_box(&newer);
    f.daemon
        .journal
        .append(&Event::AttemptCreated {
            attempt: StageAttempt {
                briefed_knowledge: Vec::new(),
                start_commits: Vec::new(),
                cloud: None,
                handover: None,
                brief_sections: None,
                id: "attempt-newer".into(),
                run_id: plan.clone(),
                stage_id: StageId(format!("stage-{}-1", plan.0)),
                number: 2,
                status: AttemptStatus::Running,
                agent_id: Some(newer.clone()),
                started_at: Some("3".into()),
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
    let typed = f.typed(&newer);

    let sent = f.message(&plan, "agent-orchestrator", &old_agent, "rebase first");
    settle(&mut f);
    assert!(
        typed.text().contains(&format!("[Sambl message {sent}]")),
        "{:?}",
        typed.text()
    );
    let message = message_by_id(&f, &sent);
    assert!(message.undeliverable.is_none());
    assert!(message.delivered_at.is_some());

    // Left queued for the old pane (an older daemon's queue): moved too.
    let left = OrchestrationMessage {
        id: "message-left".into(),
        delivered_at: None,
        ..message.clone()
    };
    f.daemon
        .journal
        .append(&Event::MessageCreated {
            message: left.clone(),
        })
        .unwrap();
    f.daemon.queue_message(&left, &f.pane(&old_pane.0)).unwrap();
    settle(&mut f);
    assert!(!f.daemon.has_pending_for(&old_pane).unwrap());
    assert!(
        typed.text().contains("[Sambl message message-left]"),
        "{:?}",
        typed.text()
    );
    let message = message_by_id(&f, "message-left");
    assert!(message.undeliverable.is_none());
    assert!(message.delivered_at.is_some());
}

/// Restart recovery sweeps what older daemons left queued for workers
/// that finished: archived, never woken for, no attention item.
#[test]
fn restart_archives_messages_left_queued_for_finished_workers() {
    let mut f = Fixture::new("undeliverable-sweep");
    let plan = f.plan("plan");
    let pane = journal_worker(&mut f, &plan, 1);
    let attempt = finish_attempt(&mut f, &plan, 1);
    for n in 0..3 {
        f.daemon
            .journal
            .append(&Event::MessageCreated {
                message: OrchestrationMessage {
                    id: format!("message-old-{n}"),
                    run_id: plan.clone(),
                    from: "agent-orchestrator".into(),
                    to: format!("agent-{attempt}"),
                    message_type: "message".into(),
                    subject: "still there?".into(),
                    body: "still there?".into(),
                    stage_id: None,
                    attempt_id: None,
                    created_at: "1".into(),
                    attention_id: None,
                    queued_for: None,
                    delivered_at: None,
                    undeliverable: None,
                    route: None,
                },
            })
            .unwrap();
        f.daemon
            .journal
            .append(&Event::MessageQueued {
                message_id: format!("message-old-{n}"),
                pane_id: pane.clone(),
            })
            .unwrap();
    }
    f.daemon
        .journal
        .append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: messages_waiting_attention_id(&pane),
                label: "3 messages wait".into(),
                run_id: Some(plan.clone()),
                kind: Some(ATTENTION_MESSAGES_WAITING.into()),
                ..Default::default()
            },
        })
        .unwrap();

    f.restart();
    assert!(!f.daemon.has_pending_for(&pane).unwrap());
    for n in 0..3 {
        let message = message_by_id(&f, &format!("message-old-{n}"));
        assert!(message.queued_for.is_none(), "{message:?}");
        assert_eq!(
            message.undeliverable.as_deref(),
            Some(format!("recipient finished ({attempt} succeeded)").as_str())
        );
    }
    assert!(f
        .daemon
        .attention()
        .unwrap()
        .iter()
        .all(|item| item.id != messages_waiting_attention_id(&pane)));
    settle(&mut f);
    assert!(f.agent_in(&pane.0).is_none(), "never woken for them");
    // Swept once: the next restart finds nothing to settle.
    let discarded = f.events(|event| matches!(event, Event::MessageDiscarded { .. }));
    assert_eq!(discarded, 3);
    f.restart();
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageDiscarded { .. })),
        discarded
    );
}

/// Held text is not durable: an `input-held` item from before a restart
/// names an agent that is gone, so the first pump clears it.
#[test]
fn input_held_items_from_before_a_restart_are_cleared() {
    let mut f = Fixture::new("held-sweep");
    let plan = f.plan("plan");
    let id = sambl_wire::input_held_attention_id(&PaneId("pane-orch".into()));
    f.daemon
        .journal
        .append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: id.clone(),
                label: "Sambl is holding 2 messages for orchestrator".into(),
                run_id: Some(plan),
                kind: Some(ATTENTION_INPUT_HELD.into()),
                agent_id: Some(AgentId("agent-gone".into())),
                ..Default::default()
            },
        })
        .unwrap();
    f.restart();
    f.daemon.pump_wakes().unwrap();
    assert!(f
        .daemon
        .attention()
        .unwrap()
        .iter()
        .all(|item| item.id != id));
}

/// After a suspend, idle panes do not all sleep at once: idleness counts
/// from the resume (`clock`).
#[test]
fn a_suspend_and_resume_is_not_idleness() {
    let mut f = Fixture::new("resume-idle");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&agent);
    f.omp_session("pane-orch", "01a0dcf9-7777-4777-8777-777777777777");
    // The PC sleeps for two hours, past the hour an idle orchestrator gets.
    f.advance(2 * 60 * MINUTE);
    f.daemon.note_clock_gap();
    f.daemon.pump_wakes().unwrap();
    assert!(
        f.sleep_of("pane-orch").is_none(),
        "the suspend is no idleness"
    );
    f.advance(59 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert!(
        f.sleep_of("pane-orch").is_none(),
        "59 minutes since the resume"
    );
    f.advance(2 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    let sleep = f
        .sleep_of("pane-orch")
        .expect("idle for an hour after the resume");
    assert_eq!(sleep.reason, SleepReason::Idle);
}

// After a restart: what was awake, `after_restart`, `PanesWakePrevious`.

impl Fixture {
    /// Stop this daemon the way a crash or a clean quit does: its agents
    /// end without anything journaled, then the journal opens again.
    fn crash(&mut self) {
        let journal = self.dir.join("journal.db");
        self.daemon = Daemon::in_memory().unwrap();
        self.daemon = Daemon::open(&journal).unwrap();
        self.install_clock();
    }

    fn queued(&self) -> Vec<String> {
        self.daemon
            .sleep
            .queue
            .iter()
            .map(|request| request.pane_id.0.clone())
            .collect()
    }

    fn previous(&self) -> PreviousPanes {
        self.daemon
            .snapshot()
            .unwrap()
            .previous_panes
            .expect("restart recorded")
    }
}

struct Scene {
    active: RunId,
    paused: RunId,
    worker: PaneId,
    paused_worker: PaneId,
}

const ACTIVE_ORCH: &str = "pane-active-orch";
const ACTIVE_HELPER: &str = "pane-active-helper";
const ACTIVE_ASLEEP: &str = "pane-active-asleep";
const ACTIVE_EXITED: &str = "pane-active-exited";
const ARCHIVED_ORCH: &str = "pane-archived-orch";
const PAUSED_ORCH: &str = "pane-paused-orch";

/// Three plans before a crash: an active one (a running worker, its
/// orchestrator and a helper awake, one pane asleep, one whose agent
/// exited), an archived one whose orchestrator was opened again, and a
/// paused one (a running worker and its orchestrator awake). `settings`
/// runs just before the crash.
fn restart_scene(tag: &str, settings: impl FnOnce(&mut Fixture, &Scene)) -> (Fixture, Scene) {
    let mut f = Fixture::new(tag);
    let active = f.plan("active");
    let archived = f.plan("archived");
    let paused = f.plan("paused");
    let (_, worker) = omp_worker(&mut f, &active, 1, "01a0dcf9-1111-4111-8111-111111111111");
    let (_, paused_worker) = omp_worker(&mut f, &paused, 2, "01a0dcf9-2222-4222-8222-222222222222");
    for (run, pane, name, session) in [
        (
            &active,
            ACTIVE_ORCH,
            "orchestrator",
            "3333-4333-8333-333333333333",
        ),
        (&active, ACTIVE_HELPER, "omp", "4444-4444-8444-444444444444"),
        (&active, ACTIVE_ASLEEP, "omp", "5555-4555-8555-555555555555"),
        (&active, ACTIVE_EXITED, "omp", "6666-4666-8666-666666666666"),
        (
            &archived,
            ARCHIVED_ORCH,
            "orchestrator",
            "7777-4777-8777-777777777777",
        ),
        (
            &paused,
            PAUSED_ORCH,
            "orchestrator",
            "8888-4888-8888-888888888888",
        ),
    ] {
        let agent = f.spawn(run, pane, name);
        // Its input box takes the plan_paused notice below at once: drawn
        // late under load, the notice stayed queued and woke the paused
        // plan's orchestrator after the crash.
        f.wait_for_input_box(&agent);
        f.omp_session(pane, &format!("01a0dcf9-{session}"));
    }
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId(ACTIVE_ASLEEP.into()),
        })
        .unwrap();
    let exited = f.agent_in(ACTIVE_EXITED).unwrap();
    f.daemon
        .execute(Command::AgentKill { agent_id: exited })
        .unwrap();
    f.daemon
        .execute(Command::RunSetArchived {
            run_id: archived.clone(),
            archived: true,
        })
        .unwrap();
    assert!(
        f.sleep_of(ARCHIVED_ORCH).is_some(),
        "archiving put it to sleep"
    );
    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId(ARCHIVED_ORCH.into()),
            fresh: false,
        })
        .unwrap();
    f.daemon
        .execute(Command::RunSetPaused {
            run_id: paused.clone(),
            paused: true,
            stop_workers: false,
            by: None,
        })
        .unwrap();
    let scene = Scene {
        active,
        paused,
        worker,
        paused_worker,
    };
    settings(&mut f, &scene);
    f.crash();
    (f, scene)
}

fn set_after_restart(f: &mut Fixture, value: AfterRestart) {
    let settings = GlobalSettings {
        after_restart: value,
        ..f.daemon.journal.global_settings().unwrap()
    };
    f.daemon.execute(Command::SettingsSet { settings }).unwrap();
}

fn set_plan_after_restart(f: &mut Fixture, run_id: &RunId, value: Option<AfterRestart>) {
    let run = f.daemon.run_by_id(run_id).unwrap();
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: PlanSettings {
                after_restart: value,
                ..run.settings
            },
        })
        .unwrap();
}

fn sorted(mut panes: Vec<String>) -> Vec<String> {
    panes.sort();
    panes
}

fn ids(panes: &[PaneId]) -> Vec<String> {
    panes.iter().map(|pane| pane.0.clone()).collect()
}

#[test]
fn a_restart_records_the_panes_that_were_awake_from_the_journal() {
    let (mut f, scene) = restart_scene("previous-record", |_, _| {});
    let previous = f.previous();
    assert_eq!(
        sorted(ids(&previous.awake)),
        sorted(vec![
            scene.worker.0.clone(),
            scene.paused_worker.0.clone(),
            ACTIVE_ORCH.into(),
            ACTIVE_HELPER.into(),
            ARCHIVED_ORCH.into(),
            PAUSED_ORCH.into(),
        ]),
        "asleep and exited panes were not awake"
    );
    assert!(previous.woken_at.is_none());
    for pane in f.daemon.snapshot().unwrap().panes {
        assert!(pane.sleeping.is_some(), "{} came back asleep", pane.id.0);
    }
    assert!(f.daemon.previous_record().unwrap().unwrap().recovered);
    // The next restart replaces it: the relaunched workers were awake, and
    // the panes still asleep since this restart stay in it (a crash before
    // "Wake previous panes" used to lose them).
    for _ in 0..4 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
    }
    assert!(f.agent_in(&scene.worker.0).is_some());
    f.crash();
    assert_eq!(
        sorted(ids(&f.previous().awake)),
        sorted(ids(&previous.awake))
    );
}

#[test]
fn a_crash_during_restart_recovery_keeps_the_panes_awake_before_it() {
    let (mut f, scene) = restart_scene("previous-interrupted", |_, _| {});
    let mut record = f.daemon.previous_record().unwrap().unwrap();
    record.recovered = false;
    f.daemon
        .journal
        .set_meta(
            "previous_panes",
            Some(&serde_json::to_string(&record).unwrap()),
        )
        .unwrap();
    f.crash();
    let awake = sorted(ids(&f.previous().awake));
    for pane in [&scene.worker.0, ACTIVE_ORCH, ARCHIVED_ORCH] {
        assert!(
            awake.iter().any(|known| known == pane),
            "{pane} in {awake:?}"
        );
    }
}

#[test]
fn after_restart_workers_wakes_running_workers_only() {
    let (f, scene) = restart_scene("after-workers", |_, _| {});
    assert_eq!(
        f.queued(),
        vec![scene.worker.0.clone(), scene.paused_worker.0.clone()],
        "the paused plan keeps its running worker"
    );
    assert_eq!(
        ids(&f.previous().asleep),
        vec![ACTIVE_ORCH.to_string(), ACTIVE_HELPER.into()],
        "what Wake previous panes would wake: no archived or paused plan's panes"
    );
}

#[test]
fn after_restart_previous_wakes_workers_then_orchestrators_then_sessions_two_at_a_time() {
    let (mut f, scene) = restart_scene("after-previous", |f, _| {
        set_after_restart(f, AfterRestart::Previous)
    });
    assert_eq!(
        f.queued(),
        vec![
            scene.worker.0.clone(),
            scene.paused_worker.0.clone(),
            ACTIVE_ORCH.into(),
            ACTIVE_HELPER.into(),
        ]
    );
    assert!(f.previous().asleep.is_empty(), "all on their way");
    f.daemon.set_wake_tuning(WakeTuning {
        ready_quiet_ms: 60_000,
        ready_box_ms: 60_000,
        ..tuning()
    });
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (3, 1));
    f.daemon.pump_wakes().unwrap();
    assert_eq!(
        f.daemon.wakes_in_flight(),
        (3, 1),
        "a stagger between wakes"
    );
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (2, 2));
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (2, 2), "at most two waking");
    for _ in 0..4 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
    }
    assert_eq!(f.daemon.wakes_in_flight().0, 0);
    let woken: Vec<String> = f
        .daemon
        .read_after(0, u64::MAX)
        .unwrap()
        .into_iter()
        .filter_map(|event| match event.event {
            Event::PaneWoken { pane_id, .. } => Some(pane_id.0),
            _ => None,
        })
        // Woken by hand before the crash.
        .filter(|pane| pane != ARCHIVED_ORCH)
        .collect();
    assert_eq!(
        woken,
        vec![
            scene.worker.0.clone(),
            scene.paused_worker.0.clone(),
            ACTIVE_ORCH.into(),
            ACTIVE_HELPER.into(),
        ]
    );
    for pane in [ARCHIVED_ORCH, PAUSED_ORCH, ACTIVE_ASLEEP, ACTIVE_EXITED] {
        assert!(f.sleep_of(pane).is_some(), "{pane} stays asleep");
    }
}

#[test]
fn after_restart_none_keeps_running_workers_asleep_until_their_plan_resumes() {
    let (mut f, scene) = restart_scene("after-none", |f, _| {
        set_after_restart(f, AfterRestart::None)
    });
    assert!(f.queued().is_empty(), "nothing wakes");
    for _ in 0..3 {
        f.advance(5 * MINUTE);
        f.daemon.pump_wakes().unwrap();
        f.daemon.check_stalls().unwrap();
    }
    let attempts = f.daemon.snapshot().unwrap().attempts;
    assert_eq!(attempts.len(), 2);
    for attempt in &attempts {
        assert_eq!(
            attempt.status,
            AttemptStatus::Running,
            "asleep, still running"
        );
        assert!(attempt.stalled_since.is_none(), "never judged while asleep");
    }
    assert_eq!(
        ids(&f.previous().asleep),
        vec![
            scene.worker.0.clone(),
            scene.paused_worker.0.clone(),
            ACTIVE_ORCH.into(),
            ACTIVE_HELPER.into(),
        ]
    );
    f.daemon
        .execute(Command::RunSetPaused {
            run_id: scene.paused.clone(),
            paused: false,
            stop_workers: false,
            by: None,
        })
        .unwrap();
    // Its orchestrator wakes for the plan-resumed notice, as always.
    let queued = f.queued();
    assert!(queued.contains(&scene.paused_worker.0), "{queued:?}");
    assert!(!queued.contains(&scene.worker.0), "{queued:?}");
    for _ in 0..4 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
    }
    assert!(f.agent_in(&scene.paused_worker.0).is_some());
    assert!(f.agent_in(&scene.worker.0).is_none());
}

#[test]
fn a_plan_override_of_after_restart_wins_over_the_global_setting() {
    let (f, scene) = restart_scene("after-override", |f, scene| {
        set_after_restart(f, AfterRestart::None);
        set_plan_after_restart(f, &scene.active, Some(AfterRestart::Previous));
    });
    assert_eq!(
        f.queued(),
        vec![
            scene.worker.0.clone(),
            ACTIVE_ORCH.into(),
            ACTIVE_HELPER.into()
        ],
        "the paused plan follows none"
    );
}

#[test]
fn wake_previous_panes_wakes_the_recorded_set_once() {
    let (mut f, scene) = restart_scene("wake-previous", |_, _| {});
    assert_eq!(f.previous().asleep.len(), 2);
    // The supervisor's item for the crash (`supervise.rs`).
    let item = daemon_restarted_attention_id(f.now());
    f.daemon
        .journal
        .append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: item.clone(),
                label: "The daemon crashed and was restarted.".into(),
                kind: Some(ATTENTION_DAEMON_RESTARTED.into()),
                ..Default::default()
            },
        })
        .unwrap();
    let wake_action = |f: &Fixture| {
        f.daemon
            .snapshot()
            .unwrap()
            .briefs
            .into_iter()
            .find(|brief| brief.id == item)
            .expect("the restart's brief")
            .actions
            .into_iter()
            .find(|action| action.id == BRIEF_ACTION_WAKE_PREVIOUS)
    };
    assert_eq!(
        wake_action(&f).expect("offered").label,
        "Wake previous panes (2)"
    );
    f.daemon
        .execute(Command::BriefAnswer {
            brief_id: item.clone(),
            answer: BriefAnswer {
                action: Some(BRIEF_ACTION_WAKE_PREVIOUS.into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    assert!(wake_action(&f).is_none(), "once");
    assert_eq!(
        f.queued(),
        vec![
            scene.worker.0.clone(),
            scene.paused_worker.0.clone(),
            ACTIVE_ORCH.into(),
            ACTIVE_HELPER.into(),
        ]
    );
    let previous = f.previous();
    assert!(previous.asleep.is_empty());
    assert!(previous.woken_at.is_some());
    let error = f
        .daemon
        .execute(Command::PanesWakePrevious)
        .unwrap_err()
        .to_string();
    assert!(error.contains("already woken"), "{error}");
    for _ in 0..6 {
        f.advance(5_000);
        f.daemon.pump_wakes().unwrap();
    }
    for pane in [ACTIVE_ORCH, ACTIVE_HELPER] {
        assert!(f.agent_in(pane).is_some(), "{pane} woken");
    }
    // Asleep again by hand: the one click never wakes it a second time.
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId(ACTIVE_HELPER.into()),
        })
        .unwrap();
    assert!(f.previous().asleep.is_empty());
    for pane in [ARCHIVED_ORCH, PAUSED_ORCH, ACTIVE_ASLEEP] {
        assert!(f.sleep_of(pane).is_some(), "{pane} stays asleep");
    }
}

// Messages addressed to a stage (`--to <stage-id>`): resolved to the
// stage's live worker when delivered, and handed once to the next worker
// that comes up when it has none.

/// A live fake-omp worker of a running stage, its attempt started by the
/// agent now in its pane (as dispatch does). Returns the stage, the pane
/// and the agent.
fn live_stage_worker(f: &mut Fixture, run_id: &RunId, n: u32) -> (StageId, PaneId, AgentId) {
    let (attempt, pane) = omp_worker(
        f,
        run_id,
        n,
        &format!("01a0dcf9-9999-4999-8999-99999999999{n}"),
    );
    let agent = f.agent_in(&pane.0).unwrap();
    f.daemon
        .journal
        .append(&Event::AttemptStarted {
            attempt_id: attempt,
            agent_id: Some(agent.clone()),
            started_at: "2".into(),
            test_level: None,
        })
        .unwrap();
    (StageId(format!("stage-{}-{n}", run_id.0)), pane, agent)
}

fn send_rpc(f: &mut Fixture, run_id: &RunId, to: &str, body: &str) -> serde_json::Value {
    let response = f.daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: Command::MessageSend {
            run_id: run_id.clone(),
            from: "orchestrator".into(),
            to: to.into(),
            message_type: "message".into(),
            subject: String::new(),
            body: body.into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        },
        trace_id: None,
        request_id: None,
    });
    assert!(response.error.is_none(), "{:?}", response.error);
    response.result.unwrap()
}

fn header_count(typed: &Typed, id: &str) -> usize {
    typed
        .text()
        .matches(&format!("[Sambl message {id}]"))
        .count()
}

#[test]
fn a_message_to_a_stage_reaches_its_live_worker() {
    let mut f = Fixture::new("stage-live");
    let plan = f.plan("plan");
    let (stage, _, worker) = live_stage_worker(&mut f, &plan, 1);
    f.wait_for_input_box(&worker);
    let typed = f.typed(&worker);

    let sent = send_rpc(&mut f, &plan, &stage.0, "use port 8080");
    let id = sent["message_id"].as_str().unwrap().to_string();
    assert_eq!(sent["delivery"], "delivered", "{sent}");
    assert_eq!(header_count(&typed, &id), 1, "{:?}", typed.text());
    assert!(typed.text().contains("use port 8080"));
    let message = f.daemon.message_show(&id).unwrap();
    assert_eq!(message.to, stage.0, "the stage stays the addressee");
    assert!(message.delivered_at.is_some());

    // The agent ID keeps working too.
    let sent = send_rpc(&mut f, &plan, &worker.0, "and rebase");
    assert_eq!(sent["delivery"], "delivered", "{sent}");
}

#[test]
fn a_stage_message_sent_while_its_worker_restarts_reaches_the_new_worker_once() {
    let mut f = Fixture::new("stage-restart");
    let plan = f.plan("plan");
    let (stage, pane, old) = live_stage_worker(&mut f, &plan, 1);

    restart_after_down(&mut f, 3);
    assert!(f.agent_in(&pane.0).is_none(), "not relaunched yet");
    let id = f.message(&plan, "orchestrator", &stage.0, "spec changed: use v2");
    assert!(
        matches!(
            f.daemon.delivery(&id).unwrap(),
            crate::messages::Delivery::Queued | crate::messages::Delivery::NotRunning
        ),
        "nobody got it yet"
    );

    f.daemon.pump_wakes().unwrap();
    let agent = f.agent_in(&pane.0).expect("worker resumed");
    assert_ne!(agent, old);
    let typed = f.typed(&agent);
    settle(&mut f);
    f.wait_for_input_box(&agent);
    settle(&mut f);
    assert_eq!(header_count(&typed, &id), 1, "{:?}", typed.text());
    assert!(f.daemon.message_show(&id).unwrap().delivered_at.is_some());

    // Later stage messages go straight to the new agent.
    let next = f.message(&plan, "orchestrator", &stage.0, "and run the tests");
    assert_eq!(header_count(&typed, &next), 1, "{:?}", typed.text());
    settle(&mut f);
    assert_eq!(header_count(&typed, &id), 1, "never twice");
}

#[test]
fn a_stage_message_without_a_worker_waits_for_the_first_one() {
    let mut f = Fixture::new("stage-none");
    let plan = f.plan("plan");
    // The stage is there, but no attempt has an agent yet.
    let (attempt, pane) = running_attempt(&mut f, &plan, 1);
    let stage = StageId(format!("stage-{}-1", plan.0));
    f.daemon
        .journal
        .append(&Event::AttemptStarted {
            attempt_id: attempt.clone(),
            agent_id: None,
            started_at: "2".into(),
            test_level: None,
        })
        .unwrap();
    let sent = send_rpc(&mut f, &plan, &stage.0, "read docs/c4.md first");
    let id = sent["message_id"].as_str().unwrap().to_string();
    assert_eq!(sent["delivery"], "not-running", "{sent}");
    assert!(f.daemon.message_show(&id).unwrap().queued_for.is_none());

    let worker = f.spawn(&plan, &pane.0, "worker · work 1");
    let message = f.daemon.message_show(&id).unwrap();
    assert_eq!(message.queued_for.as_ref(), Some(&pane), "queued for it");
    let typed = f.typed(&worker);
    f.wait_for_input_box(&worker);
    settle(&mut f);
    assert_eq!(header_count(&typed, &id), 1, "{:?}", typed.text());
    assert!(f.daemon.message_show(&id).unwrap().delivered_at.is_some());
    assert_eq!(
        f.events(|event| matches!(event, Event::MessageQueued { .. })),
        1,
        "queued once"
    );
}

#[test]
fn messages_to_unknown_recipients_are_rejected_or_routed() {
    let mut f = Fixture::new("stage-unknown");
    let plan = f.plan("plan");
    let other = f.plan("other");
    let (stage, _, worker) = live_stage_worker(&mut f, &plan, 1);
    let (other_stage, _, other_worker) = live_stage_worker(&mut f, &other, 1);
    let send = |f: &mut Fixture, to: &str| {
        f.daemon.execute(Command::MessageSend {
            run_id: plan.clone(),
            from: "orchestrator".into(),
            to: to.into(),
            message_type: "message".into(),
            subject: String::new(),
            body: "hello".into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        })
    };
    // An agent or stage of another plan: the sender picked the wrong run.
    for to in ["worker", other_stage.0.as_str(), other_worker.0.as_str()] {
        let error = send(&mut f, to).unwrap_err().to_string();
        assert!(
            error.contains(&format!("unknown recipient '{to}'"))
                && error.contains("not an agent of run")
                && error.contains("not a stage of run")
                && error.contains("not orchestrator"),
            "{to}: {error}"
        );
    }
    for to in ["orchestrator", "user", stage.0.as_str(), worker.0.as_str()] {
        send(&mut f, to).unwrap_or_else(|e| panic!("{to}: {e}"));
    }
    // Nobody owns an agent that exists nowhere or a stage of no plan: the
    // Coordinator gets it (ADR-008), with where it was meant to go.
    for to in ["agent-nobody", "stage-nowhere"] {
        send(&mut f, to).unwrap_or_else(|e| panic!("{to}: {e}"));
        let routed = f.daemon.snapshot().unwrap().messages.pop().unwrap();
        assert_eq!(routed.to, COORDINATOR_ROLE, "{to}");
        let route = routed.route.unwrap();
        assert_eq!(route.routed_from.as_deref(), Some(to));
        assert!(route.reason.is_some_and(|why| why.contains(to)));
    }
    // An agent of the plan that exited is known: journaled, not running.
    f.daemon
        .execute(Command::AgentKill {
            agent_id: worker.clone(),
        })
        .unwrap();
    let sent = send_rpc(&mut f, &plan, &worker.0, "late");
    assert_eq!(sent["delivery"], "not-running", "{sent}");
    assert_eq!(f.daemon.snapshot().unwrap().messages.len(), 7);
}

#[test]
fn editing_a_running_stage_spec_tells_its_worker() {
    let mut f = Fixture::new("stage-edit");
    let plan = f.plan("plan");
    let (stage, _, worker) = live_stage_worker(&mut f, &plan, 1);
    f.wait_for_input_box(&worker);
    let typed = f.typed(&worker);
    let edit =
        |spec: Option<&str>, title: Option<&str>, kind: Option<StageKind>| Command::PlanEditStage {
            run_id: plan.clone(),
            stage_id: stage.clone(),
            stage_kind: kind,
            title: title.map(str::to_string),
            spec: spec.map(str::to_string),
            parallel_group: None,
            repos: None,
            test_level: None,
            clear_test_level: false,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        };

    let error = f
        .daemon
        .execute(edit(Some("x"), None, Some(StageKind::Reviewer)))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("cannot change --kind of the Running stage"),
        "{error}"
    );
    let mut repos = edit(None, None, None);
    if let Command::PlanEditStage { repos, .. } = &mut repos {
        *repos = Some(vec![".".into()]);
    }
    assert!(f.daemon.execute(repos).is_err(), "repos stay locked");

    // A title alone: no notice.
    f.daemon
        .execute(edit(None, Some("work 1, renamed"), None))
        .unwrap();
    assert!(typed.text().is_empty(), "{:?}", typed.text());

    let spec = format!("Use the v2 API.\n{}\nThe end.", "y".repeat(2000));
    f.daemon.execute(edit(Some(&spec), None, None)).unwrap();
    let stages = f.daemon.snapshot().unwrap().stages;
    let edited = stages.iter().find(|s| s.id == stage).unwrap();
    assert_eq!(edited.spec, spec);
    assert_eq!(edited.title, "work 1, renamed");
    assert_eq!(edited.status, StageStatus::Running, "still running");
    let notice = f
        .daemon
        .snapshot()
        .unwrap()
        .messages
        .into_iter()
        .find(|message| message.message_type == crate::messages::STAGE_SPEC_UPDATED_MESSAGE)
        .expect("a spec-updated message");
    assert_eq!(notice.to, stage.0);
    assert_eq!(notice.from, "daemon");
    assert!(
        notice.body.contains(&spec),
        "the full spec is in the message"
    );
    let text = typed.text();
    assert!(
        text.contains("Your stage spec was updated") && text.contains("Use the v2 API."),
        "{text:?}"
    );
    assert!(
        text.contains(&format!(
            "[truncated; read it all with sambl message show {}]",
            notice.id
        )),
        "a long spec points to message show: {text:?}"
    );
    assert!(notice.delivered_at.is_some());

    // The same spec again: nothing new to say.
    f.daemon.execute(edit(Some(&spec), None, None)).unwrap();
    assert_eq!(header_count(&typed, &notice.id), 1);
    assert_eq!(
        f.daemon
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .filter(|message| message.message_type == crate::messages::STAGE_SPEC_UPDATED_MESSAGE)
            .count(),
        1
    );
}

#[test]
fn message_list_filters_and_limits_a_runs_messages() {
    let mut f = Fixture::new("message-list");
    let plan = f.plan("plan");
    let other = f.plan("other");
    let (stage, _, worker) = live_stage_worker(&mut f, &plan, 1);
    let first = f.message(&plan, &worker.0, "orchestrator", "first");
    let second = f.message(&plan, "orchestrator", &stage.0, "second");
    let third = f.message(&plan, "orchestrator", "user", "third");
    f.message(&other, "x", "orchestrator", "elsewhere");
    let ids = |list: Vec<OrchestrationMessage>| -> Vec<String> {
        list.into_iter().map(|message| message.id).collect()
    };
    let list = |to: Option<&str>,
                from: Option<&str>,
                stage: Option<&StageId>,
                since: Option<&str>,
                limit| {
        f.daemon
            .message_list(&plan, to, from, stage, since, limit)
            .unwrap()
    };
    assert_eq!(
        ids(list(None, None, None, None, None)),
        [first.as_str(), second.as_str(), third.as_str()]
    );
    assert_eq!(
        ids(list(Some(&stage.0), None, None, None, None)),
        [second.as_str()]
    );
    assert_eq!(
        ids(list(None, Some("orchestrator"), None, None, None)),
        [second.as_str(), third.as_str()]
    );
    assert_eq!(
        ids(list(None, None, Some(&stage), None, None)),
        [second.as_str()]
    );
    assert_eq!(
        ids(list(None, None, None, Some(&first), None)),
        [second.as_str(), third.as_str()]
    );
    assert_eq!(ids(list(None, None, None, None, Some(1))), [third.as_str()]);
    assert!(f
        .daemon
        .message_list(&plan, None, None, None, Some("message-nope"), None)
        .is_err());
    assert!(f.daemon.message_show("message-nope").is_err());
    assert_eq!(f.daemon.message_show(&second).unwrap().body, "second");
}

/// The PC slept for hours while a typed message waited to be confirmed:
/// the first look after the wake neither gives the confirm up (a dialog
/// still covers the box), nor counts the text unsent before the grace
/// for Claude to show it ran again, nor ends a turn-end settle. Awake time
/// past each limit still does.
#[test]
fn a_sleep_through_submit_confirms_and_turn_end_settles_fires_none_on_waking() {
    const HOURS: u64 = 3 * 3_600_000;
    let mut f = Fixture::new("confirm-resume");
    let (agent, _typed) = owed_confirm(&mut f, "plan");
    // No input box (a turn runs): the confirm waits, ten awake minutes.
    show(&f, &agent, "\u{273B} Thinking\u{2026} (esc to interrupt)\n");
    f.advance(50);
    let now = f.now();
    f.daemon.confirm_submits(now).unwrap();
    assert!(f.daemon.sleep.confirm.contains_key("pane-orch"));
    f.advance(HOURS);
    f.daemon.note_clock_gap();
    let now = f.now();
    f.daemon.confirm_submits(now).unwrap();
    assert!(
        f.daemon.sleep.confirm.contains_key("pane-orch"),
        "not given up on waking"
    );
    f.advance(crate::deliver::CONFIRM_GIVE_UP_MS);
    let now = f.now();
    f.daemon.confirm_submits(now).unwrap();
    assert!(f.daemon.sleep.confirm.is_empty(), "given up awake");

    // The box emptied, the transcript does not show the text yet: within
    // the grace (200 ms here) it is looked for again.
    f.daemon.sleep.retypes.clear();
    // An outbox entry: typed again (back to the outbox) if unseen.
    let mut owed = crate::deliver::Confirm::new(&agent, f.now(), CONFIRMED, false);
    owed.what = Some(crate::deliver::Typed::Outgoing(crate::deliver::Outgoing {
        agent: agent.clone(),
        text: CONFIRMED.into(),
        what: "test",
    }));
    f.daemon.sleep.confirm.insert("pane-orch".into(), owed);
    show(&f, &agent, &claude_box(" Claude Code v2.1.283", ""));
    f.advance(50);
    let now = f.now();
    f.daemon.confirm_submits(now).unwrap();
    assert!(f.daemon.sleep.confirm.contains_key("pane-orch"));
    f.advance(HOURS);
    f.daemon.note_clock_gap();
    let now = f.now();
    f.daemon.confirm_submits(now).unwrap();
    assert!(
        f.daemon.sleep.confirm.contains_key("pane-orch"),
        "still in its grace on waking"
    );
    assert!(f.daemon.sleep.retypes.is_empty(), "no retype on waking");
    f.advance(200);
    let now = f.now();
    f.daemon.confirm_submits(now).unwrap();
    assert!(f.daemon.sleep.confirm.is_empty());
    assert_eq!(f.daemon.sleep.retypes.len(), 1, "unseen after the grace");

    // A Stop hook just reported a turn end: nothing is typed for the
    // settle time (100 ms here), counted again after a wake.
    f.daemon.turn_ended(&agent);
    f.advance(50);
    assert!(matches!(
        f.daemon.input_hold(&agent),
        Some(crate::deliver::Hold::TurnEnding)
    ));
    f.advance(HOURS);
    f.daemon.note_clock_gap();
    assert!(matches!(
        f.daemon.input_hold(&agent),
        Some(crate::deliver::Hold::TurnEnding)
    ));
    f.advance(100);
    assert!(f.daemon.input_hold(&agent).is_none(), "settled awake");
}

// Dead and replaced panes (docs/investigations/oom-2026-12-04.md, stage 4).

/// End `agent`'s process behind the daemon's back, as a crash or a memory
/// kill does, and let `poll_exits` reap it.
fn crash_agent(f: &mut Fixture, agent: &AgentId) {
    let _ = f.daemon.ptys[&agent.0].child.lock().unwrap().kill();
    for _ in 0..400 {
        f.daemon.poll_exits().unwrap();
        if !f.daemon.ptys.contains_key(&agent.0) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("{} was never reaped", agent.0);
}

#[test]
fn an_agent_that_dies_while_awake_leaves_its_pane_asleep_as_exited() {
    let mut f = Fixture::new("exited");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-helper", "omp");
    f.wait_for_output(&agent);
    f.omp_session("pane-helper", "01a0dcf9-6666-4666-8666-666666666666");
    crash_agent(&mut f, &agent);

    let sleep = f.sleep_of("pane-helper").expect("asleep, not dead");
    assert_eq!(sleep.reason, SleepReason::Exited);
    assert_eq!(sleep.cannot_resume, None);
    assert!(sleep.screen.contains("sambl fake omp"), "{}", sleep.screen);
    // Sleep is a no-op on it; nothing is stopped twice.
    let exits = f.events(|event| matches!(event, Event::AgentExited { .. }));
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-helper".into()),
        })
        .unwrap();
    assert_eq!(
        f.sleep_of("pane-helper").unwrap().reason,
        SleepReason::Exited
    );
    assert_eq!(
        f.events(|event| matches!(event, Event::AgentExited { .. })),
        exits
    );

    // A message to the agent it was wakes it, like any sleeping pane.
    let id = f.message(&plan, "user", &agent.0, "are you there?");
    assert_eq!(f.daemon.wakes_in_flight(), (1, 0));
    f.daemon.pump_wakes().unwrap();
    let woken = f.agent_in("pane-helper").expect("woken for its message");
    assert_ne!(woken, agent);
    assert!(f.sleep_of("pane-helper").is_none());
    for _ in 0..400 {
        f.advance(1_000);
        f.daemon.pump_wakes().unwrap();
        let delivered = f
            .daemon
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|message| message.id == id && message.delivered_at.is_some());
        if delivered {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("the message was never typed into the woken pane");
}

#[test]
fn a_pane_left_dead_by_an_older_daemon_can_be_slept_and_woken() {
    let mut f = Fixture::new("dead");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-a", "omp");
    f.wait_for_output(&agent);
    f.omp_session("pane-a", "01a0dcf9-7777-4777-8777-777777777777");
    let other = f.spawn(&plan, "pane-b", "omp");
    f.wait_for_output(&other);
    f.omp_session("pane-b", "01a0dcf9-8888-4888-8888-888888888888");
    // Killed with only its exit journaled: awake, with no agent.
    for agent in [&agent, &other] {
        f.daemon
            .execute(Command::AgentKill {
                agent_id: agent.clone(),
            })
            .unwrap();
    }
    assert!(f.sleep_of("pane-a").is_none() && f.agent_in("pane-a").is_none());

    // Sleep succeeds instead of "no live agent to put to sleep".
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-a".into()),
        })
        .unwrap();
    assert_eq!(f.sleep_of("pane-a").unwrap().reason, SleepReason::Exited);
    // Wake works instead of "is not asleep".
    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-b".into()),
            fresh: false,
        })
        .unwrap();
    assert!(f.agent_in("pane-b").is_some(), "resumed in its pane");
    assert_eq!(
        f.events(|event| matches!(
            event,
            Event::PaneSlept { pane_id, sleep } if pane_id.0 == "pane-b" && sleep.reason == SleepReason::Exited
        )),
        1
    );
    // A plain terminal is no agent pane: nothing to sleep.
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: plan.clone(),
            pane_id: PaneId("pane-shell".into()),
            profile: AgentProfile {
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                name: "shell".into(),
                binary: "cmd".into(),
                args: vec!["/c".into(), "echo shell".into()],
                profile: String::new(),
                native_session: None,
                claude_account: None,
                claude_fork_from: None,
            },
        })
        .unwrap();
    for _ in 0..200 {
        f.daemon.poll_exits().unwrap();
        if f.agent_in("pane-shell").is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        f.sleep_of("pane-shell").is_none(),
        "an ended shell stays as it is"
    );
}

#[test]
fn a_failed_queued_wake_is_tried_again_with_backoff_then_raises_an_item() {
    let mut f = Fixture::new("retry");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-helper", "omp");
    f.wait_for_output(&agent);
    f.omp_session("pane-helper", "01a0dcf9-9999-4999-8999-999999999999");
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-helper".into()),
        })
        .unwrap();
    // Its agent CLI is gone: every start fails.
    for _ in 0..200 {
        if std::fs::remove_file(&f.omp).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(!f.omp.exists());
    let pane = PaneId("pane-helper".into());
    let failed = |f: &Fixture| f.events(|event| matches!(event, Event::PaneWakeFailed { .. }));
    f.daemon.enqueue_wake(pane.clone(), None);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(failed(&f), 1);
    for (tries, minutes) in [(1, 1), (2, 2), (3, 5), (4, 10), (5, 10)] {
        assert_eq!(f.daemon.sleep.wake_retries["pane-helper"].failures, tries);
        assert!(f.daemon.sleep.queue.is_empty());
        f.advance(minutes * MINUTE - 1_000);
        f.daemon.pump_wakes().unwrap();
        assert_eq!(failed(&f), tries as usize, "not before {minutes} min");
        f.advance(1_000);
        f.daemon.pump_wakes().unwrap();
        assert_eq!(
            failed(&f),
            tries as usize + 1,
            "tried again after {minutes} min"
        );
    }
    // Six tries: Sambl stops and says so.
    assert!(f.daemon.sleep.wake_retries.is_empty());
    let item = f
        .daemon
        .snapshot()
        .unwrap()
        .attention
        .into_iter()
        .find(|item| item.id == pane_wake_failed_attention_id(&pane))
        .expect("pane-wake-failed item");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_PANE_WAKE_FAILED));
    assert!(
        item.label.contains("did not wake after 6 tries"),
        "{}",
        item.label
    );
    f.advance(60 * MINUTE);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(failed(&f), 6, "not tried again");

    // Its agent CLI is back and the user wakes it: the item goes.
    fake_omp(&f.dir);
    f.daemon
        .execute(Command::PaneWake {
            pane_id: pane.clone(),
            fresh: false,
        })
        .unwrap();
    assert!(f.agent_in("pane-helper").is_some());
    assert!(!f
        .daemon
        .snapshot()
        .unwrap()
        .attention
        .iter()
        .any(|item| item.id == pane_wake_failed_attention_id(&pane)));
}

#[test]
fn wake_retries_back_off_and_a_start_refused_for_commit_uses_no_try() {
    let delays: Vec<Option<u64>> = (1..=PANE_WAKE_TRIES)
        .map(crate::sleep::wake_retry_delay)
        .collect();
    assert_eq!(
        delays,
        [Some(1), Some(2), Some(5), Some(10), Some(10), None]
            .map(|minutes| minutes.map(|m| m * MINUTE))
    );
    assert_eq!(crate::sleep::wake_retry_delay(0), Some(MINUTE));
    assert_eq!(crate::sleep::STATUS_COMMITMENT_LIMIT, 3_221_225_773);
}

#[test]
fn queued_wakes_wait_for_memory_and_start_once_it_is_free() {
    let mut f = Fixture::new("wake-memory");
    let plan = f.plan("plan");
    let agent = f.spawn(&plan, "pane-helper", "omp");
    f.wait_for_output(&agent);
    f.omp_session("pane-helper", "01a0dcf9-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-helper".into()),
        })
        .unwrap();
    let gib = 1u64 << 30;
    let free = Arc::new(AtomicU64::new(2 * gib));
    f.daemon.set_memory_status_probe(|| {
        Some(sambl_natives::memory::MemoryStatus {
            total_ram: 16 << 30,
            commit_limit: 32 << 30,
            commit_free: 8 << 30,
            ram_free: 8 << 30,
        })
    });
    let probe = Arc::clone(&free);
    f.daemon.set_memory_probe(move || {
        let commit = probe.load(Ordering::SeqCst);
        Some(crate::memory::FreeMemory {
            commit,
            ram: commit,
            ..Default::default()
        })
    });
    // 2 GiB free: under the 1.5 GiB daemon floor plus 768 MiB for a start.
    f.daemon.enqueue_wake(PaneId("pane-helper".into()), None);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.daemon.wakes_in_flight(), (1, 0), "held in its queue");
    assert!(f.agent_in("pane-helper").is_none());
    let held = f.daemon.memory.held[crate::memory::WAKE_HOLD].clone();
    assert!(held.what.contains("pane-helper"), "{}", held.what);
    assert!(
        held.reason
            .starts_with("waiting: memory, 2.0 GiB free, 2.2 GiB needed"),
        "{}",
        held.reason
    );

    free.store(3 * gib, Ordering::SeqCst);
    f.advance(1_000);
    f.daemon.pump_wakes().unwrap();
    assert!(f.agent_in("pane-helper").is_some(), "woken once it fits");
    assert!(!f.daemon.memory.held.contains_key(crate::memory::WAKE_HOLD));
}

/// An orchestrator pane of `run_id` journaled as launched with the fake
/// omp; `exits`: its agent's exit journaled too (a dead pane).
fn journal_orchestrator(f: &mut Fixture, run_id: &RunId, pane: &str, exits: bool) {
    let agent = AgentId(format!("agent-{pane}"));
    let cwd = f.dir.join("plan").to_string_lossy().into_owned();
    let binary = f.omp.to_string_lossy().into_owned();
    let journal = &mut f.daemon.journal;
    journal
        .append(&Event::AgentSpawned {
            agent: Agent {
                id: agent.clone(),
                profile: "orchestrator · omp".into(),
                run_id: run_id.clone(),
                pane_id: PaneId(pane.into()),
            },
            pane: Pane {
                id: PaneId(pane.into()),
                run_id: run_id.clone(),
                title: "orchestrator · omp".into(),
                restart: Some(PaneRestart {
                    cwd,
                    profile: AgentProfile {
                        skip_permissions: None,
                        permission_mode: None,
                        allowed_tools: Vec::new(),
                        name: "orchestrator · omp".into(),
                        binary,
                        args: Vec::new(),
                        profile: String::new(),
                        native_session: None,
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
    if exits {
        journal
            .append(&Event::AgentExited {
                agent_id: agent,
                code: 3_221_226_505,
            })
            .unwrap();
    }
}

fn orchestrator_panes(f: &Fixture, run_id: &RunId) -> Vec<String> {
    f.daemon
        .snapshot()
        .unwrap()
        .panes
        .into_iter()
        .filter(|pane| pane.run_id == *run_id && crate::sleep::is_orchestrator(pane))
        .map(|pane| pane.id.0)
        .collect()
}

#[test]
fn a_restart_closes_orchestrator_panes_a_newer_one_replaced_and_moves_their_messages() {
    // 2026-12-01: two crashed orchestrators (never marked) beside the one
    // `plan start` launched; the restart woke all three.
    let mut f = Fixture::new("stale-orch");
    let plan = f.plan("plan");
    journal_orchestrator(&mut f, &plan, "pane-orchestrator-1", true);
    journal_orchestrator(&mut f, &plan, "pane-orchestrator-2", true);
    journal_orchestrator(&mut f, &plan, "pane-orchestrator-3", false);
    f.omp_session(
        "pane-orchestrator-3",
        "01a0dcf9-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
    );
    // A dead helper of the same plan, not an orchestrator.
    let helper = f.spawn(&plan, "pane-helper", "omp");
    f.daemon
        .execute(Command::AgentKill { agent_id: helper })
        .unwrap();
    let id = f.message(&plan, "agent-worker", "orchestrator", "stage done");
    f.daemon
        .journal
        .append(&Event::MessageQueued {
            message_id: id.clone(),
            pane_id: PaneId("pane-orchestrator-1".into()),
        })
        .unwrap();
    set_after_restart(&mut f, AfterRestart::Previous);

    f.crash();
    assert_eq!(orchestrator_panes(&f, &plan), ["pane-orchestrator-3"]);
    assert_eq!(
        f.events(|event| matches!(
            event,
            Event::PaneReplaced { by, .. } if by.0 == "pane-orchestrator-3"
        )),
        2
    );
    let message = message_by_id(&f, &id);
    assert_eq!(
        message.queued_for.as_ref().map(|pane| pane.0.as_str()),
        Some("pane-orchestrator-3"),
        "its message went to the one kept"
    );
    // The dead helper sleeps as exited and is not woken; the orchestrator
    // that was awake wakes (for its message, and as a previous pane).
    assert_eq!(
        f.sleep_of("pane-helper").unwrap().reason,
        SleepReason::Exited
    );
    assert_eq!(f.queued(), ["pane-orchestrator-3"]);

    // A second restart changes nothing.
    f.crash();
    assert_eq!(orchestrator_panes(&f, &plan), ["pane-orchestrator-3"]);
}

#[test]
fn plan_start_replaces_an_orchestrator_that_cannot_wake_and_a_restart_keeps_one() {
    let mut f = Fixture::new("replace-orch");
    let plan = f.plan("plan");
    // An orchestrator that died with no conversation to resume.
    let old = f.spawn(&plan, "pane-orch-old", "orchestrator · omp");
    f.wait_for_output(&old);
    crash_agent(&mut f, &old);
    let sleep = f.sleep_of("pane-orch-old").unwrap();
    assert_eq!(sleep.reason, SleepReason::Exited);
    assert!(sleep.cannot_resume.is_some());
    let id = f.message(&plan, "agent-worker", "orchestrator", "stage done");

    f.daemon
        .execute(Command::RunStart {
            run_id: plan.clone(),
            request: None,
            by: None,
        })
        .unwrap();
    let panes = orchestrator_panes(&f, &plan);
    assert_eq!(panes.len(), 1, "{panes:?}");
    let new = panes[0].clone();
    assert_ne!(new, "pane-orch-old");
    assert!(f.agent_in(&new).is_some(), "the new orchestrator runs");
    assert_eq!(
        f.events(|event| matches!(event, Event::PaneReplaced { pane_id, .. } if pane_id.0 == "pane-orch-old")),
        1
    );
    let message = message_by_id(&f, &id);
    assert!(
        message.delivered_at.is_some()
            || message
                .queued_for
                .as_ref()
                .is_some_and(|pane| pane.0 == new),
        "its message follows the new one: {message:?}"
    );

    // A restart leaves exactly one orchestrator, the new one.
    set_after_restart(&mut f, AfterRestart::Previous);
    f.crash();
    assert_eq!(orchestrator_panes(&f, &plan), std::slice::from_ref(&new));
    for _ in 0..20 {
        f.advance(2_000);
        f.daemon.pump_wakes().unwrap();
    }
    let live: Vec<AgentId> = f
        .daemon
        .snapshot()
        .unwrap()
        .agents
        .into_iter()
        .filter(|agent| agent.run_id == plan && f.daemon.live_pty(&agent.id).is_some())
        .map(|agent| agent.id)
        .collect();
    assert!(live.len() <= 1, "at most one live orchestrator: {live:?}");
}

/// A merge held for `plan` by a session dirtying its checkout: archiving
/// looks at that checkout again (Git, outside the lock).
fn hold_merge(f: &mut Fixture, plan: &RunId) -> String {
    let id = session_dirty_checkout_attention_id(plan);
    f.daemon
        .journal
        .append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: id.clone(),
                label: "held".into(),
                run_id: Some(plan.clone()),
                kind: Some(ATTENTION_SESSION_DIRTY_CHECKOUT.into()),
                ..Default::default()
            },
        })
        .unwrap();
    id
}

/// Knowledge scoped to `plan`: archived unlanded, the Coordinator is asked
/// whether it goes.
fn scoped_knowledge(f: &mut Fixture, plan: &RunId, title: &str) {
    let run = f.daemon.run_by_id(plan).unwrap();
    f.daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: workspace_key(&run.root, &run.id),
            entry_id: None,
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
            scope: Some(Some(KnowledgeScope {
                run_id: plan.clone(),
                on_land: KnowledgeOnLand::Retire,
            })),
        })
        .unwrap();
}

/// Entries whose plan closed unlanded, put to the Coordinator to release
/// or let expire.
fn asked_knowledge(daemon: &Daemon) -> usize {
    daemon
        .journal
        .knowledge()
        .unwrap()
        .iter()
        .filter(|entry| entry.release_asked.is_some())
        .count()
}

/// The fixture's daemon behind a lock, as serving; put back by
/// [`unshare`].
fn share(f: &mut Fixture) -> Arc<Mutex<Daemon>> {
    let daemon = std::mem::replace(&mut f.daemon, Daemon::in_memory().unwrap());
    Arc::new(Mutex::new(daemon))
}

fn unshare(f: &mut Fixture, shared: Arc<Mutex<Daemon>>) {
    f.daemon = Arc::try_unwrap(shared)
        .unwrap_or_else(|_| panic!("the daemon is still shared"))
        .into_inner()
        .unwrap();
}

/// Archiving a plan with several live panes, a held merge and scoped
/// knowledge holds the daemon lock only briefly per look: the panes' exits
/// and the held checkout's Git (held here at the test gate) are awaited
/// without it, and other requests are served meanwhile.
#[test]
fn archiving_a_busy_plan_holds_the_lock_briefly_and_serves_other_requests() {
    let mut f = Fixture::new("archive-holds");
    let plan = f.plan("busy");
    let root = f.dir.join("busy");
    let orchestrator = f.spawn(&plan, "pane-orch", "orchestrator");
    f.wait_for_output(&orchestrator);
    for n in 1..4 {
        f.spawn(&plan, &format!("pane-helper-{n}"), "omp");
    }
    let held = hold_merge(&mut f, &plan);
    for n in 0..3 {
        scoped_knowledge(&mut f, &plan, &format!("Mock endpoint {n}"));
    }
    crate::prepare::test_gate::close(&root);
    let shared = share(&mut f);
    let archiving = Arc::clone(&shared);
    let id = plan.clone();
    let archive = std::thread::spawn(move || {
        let mut access = crate::archive::TimedAccess::new(&archiving);
        let done = crate::archive::set_archived(&mut access, &id, true);
        (done, access.holds)
    });
    let started = std::time::Instant::now();
    while !crate::prepare::test_gate::waiting(&root) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "the archive never reached its Git"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Archived and its panes asleep already; the daemon answers while the
    // archive waits in its Git.
    for _ in 0..20 {
        let asked = std::time::Instant::now();
        let daemon = shared.lock().unwrap();
        assert!(asked.elapsed() < std::time::Duration::from_secs(1));
        assert!(daemon.run_by_id(&plan).unwrap().archived);
        drop(daemon);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let asked = std::time::Instant::now();
    let snapshot = crate::http::rpc_dispatch(
        &shared,
        RpcRequest {
            jsonrpc: "2.0".into(),
            id: 2,
            method: "cmd".into(),
            params: Command::Snapshot,
            trace_id: None,
            request_id: None,
        },
    );
    assert!(snapshot.error.is_none(), "{snapshot:?}");
    assert!(asked.elapsed() < std::time::Duration::from_secs(2));
    crate::prepare::test_gate::open(&root);
    let (done, holds) = archive.join().unwrap();
    done.unwrap();
    unshare(&mut f, shared);
    // Every look was short (a few ms here; 1 s leaves room for a loaded
    // machine), and there were few of them.
    let longest = holds.iter().map(|(_, ms, _)| *ms).max().unwrap();
    assert!(longest < 1_000, "{holds:?}");
    assert!(holds.len() <= 10, "{holds:?}");
    for n in [
        "pane-orch",
        "pane-helper-1",
        "pane-helper-2",
        "pane-helper-3",
    ] {
        assert_eq!(f.sleep_of(n).expect("asleep").reason, SleepReason::Archived);
    }
    // The held merge is released and the plan's knowledge settled.
    let items = f.daemon.journal.attention().unwrap();
    assert!(!items.iter().any(|item| item.id == held));
    assert_eq!(asked_knowledge(&f.daemon), 3);
}

/// `sambl plan archive --run a,b,c`: each plan journaled on its own, the
/// work they share done once (one pane stop for all panes, one held-merge
/// pass, one knowledge settle, one brief pass), an unknown plan refused
/// alone, a repeated one done once; restored together the same way.
#[test]
fn a_batch_archive_does_the_shared_work_once_and_refuses_an_unknown_plan_alone() {
    let mut f = Fixture::new("archive-batch");
    let plans: Vec<RunId> = ["one", "two", "three"]
        .into_iter()
        .map(|name| f.plan(name))
        .collect();
    let mut helds = Vec::new();
    for (n, plan) in plans.iter().enumerate() {
        let agent = f.spawn(plan, &format!("pane-{n}"), "orchestrator");
        f.wait_for_output(&agent);
        helds.push(hold_merge(&mut f, plan));
        scoped_knowledge(&mut f, plan, &format!("Mock {n}"));
    }
    let shared = share(&mut f);
    let asked = vec![
        plans[0].clone(),
        RunId("run-404".into()),
        plans[1].clone(),
        plans[2].clone(),
        plans[0].clone(),
    ];
    let mut access = crate::archive::TimedAccess::new(&shared);
    let done = crate::archive::set_archived_many(&mut access, &asked, true).unwrap();
    let report: Vec<(String, Option<String>)> = done
        .plans
        .iter()
        .map(|plan| (plan.run_id.0.clone(), plan.refused.clone()))
        .collect();
    assert_eq!(
        report,
        [
            (plans[0].0.clone(), None),
            ("run-404".into(), Some("unknown run run-404".into())),
            (plans[1].0.clone(), None),
            (plans[2].0.clone(), None),
        ]
    );
    // Each shared step once: the pane stop's two looks for the three
    // plans' panes, one held-merge pass (its look, then one per item), one
    // knowledge settle (reader, then its writes), one look for briefs and
    // the sweep; only the dependents get a look per plan.
    let steps: Vec<&str> = done.laps.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        steps,
        [
            "journal",
            "panes",
            "briefs",
            "held_merges",
            "knowledge",
            "dependents"
        ]
    );
    assert_eq!(access.looks_from("sleep.rs"), 2, "{:?}", access.holds);
    assert_eq!(
        access.looks_from("sessions.rs"),
        1 + 3,
        "{:?}",
        access.holds
    );
    assert_eq!(
        access.looks_from("knowledge_sync.rs"),
        2,
        "{:?}",
        access.holds
    );
    assert_eq!(access.looks_from("archive.rs"), 2 + 3, "{:?}", access.holds);
    unshare(&mut f, shared);
    let archived_events = f
        .daemon
        .read_after(0, u64::MAX)
        .unwrap()
        .into_iter()
        .filter(|event| matches!(event.event, Event::RunArchived { archived: true, .. }))
        .count();
    assert_eq!(archived_events, 3);
    let items = f.daemon.journal.attention().unwrap();
    assert!(!items.iter().any(|item| helds.contains(&item.id)));
    assert_eq!(asked_knowledge(&f.daemon), 3);
    for n in 0..3 {
        let pane = format!("pane-{n}");
        assert_eq!(
            f.sleep_of(&pane).expect(&pane).reason,
            SleepReason::Archived
        );
    }

    // Restored together: each plan reported, nothing stopped.
    let shared = share(&mut f);
    let mut access = crate::archive::TimedAccess::new(&shared);
    let restored = crate::archive::set_archived_many(&mut access, &plans, false).unwrap();
    assert!(restored.plans.iter().all(|plan| plan.refused.is_none()));
    assert_eq!(access.looks_from("sleep.rs"), 0);
    unshare(&mut f, shared);
    assert!(plans
        .iter()
        .all(|plan| !f.daemon.run_by_id(plan).unwrap().archived));

    // One by one, the same three plans take three of each (a pane look
    // each: their panes sleep since the batch, nothing is left to stop).
    let shared = share(&mut f);
    let mut access = crate::archive::TimedAccess::new(&shared);
    for plan in &plans {
        crate::archive::set_archived(&mut access, plan, true).unwrap();
    }
    assert_eq!(access.looks_from("sleep.rs"), 3, "{:?}", access.holds);
    assert_eq!(access.looks_from("archive.rs"), 3 * 3, "{:?}", access.holds);
    unshare(&mut f, shared);
}
