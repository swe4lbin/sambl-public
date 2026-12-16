//! Stalled workers (`stall`): a running attempt's worker is a copy of the
//! test fake agent named `omp` in a Git checkout, with an injected clock and
//! CPU time. What the daemon types into it is captured instead of reaching
//! the fake (whose echo would be output the test did not write), and the
//! pane's output is written into its scrollback where a test needs it.
//! Never a real agent.

use crate::stall::{nudge_text, NUDGE_MESSAGE_TYPE, STALL_CHECK_MS};
use crate::*;
use sambl_natives::scratch::TempGuard;
use std::sync::atomic::{AtomicU64, Ordering};

const START: u64 = 1_000_000_000;
const MINUTE: u64 = 60_000;
const ATTEMPT: &str = "attempt-stall";

struct Fixture {
    repo: PathBuf,
    daemon: Daemon,
    clock: Arc<AtomicU64>,
    cpu: Arc<AtomicU64>,
    run_id: RunId,
    agent: AgentId,
    typed: Arc<Mutex<Vec<u8>>>,
    /// The worker's real stdin, kept open so it does not exit.
    _stdin: Box<dyn std::io::Write + Send>,
    /// Last, so it is removed after everything above.
    _dir: TempGuard,
}

/// Captures what the daemon types into the worker's pane.
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

impl Fixture {
    /// A plan whose stage runs attempt `attempt-stall`; its worker is live
    /// and settled, and a first check has taken the baseline at `START`.
    /// `plan_minutes` overrides the plan's stall minutes.
    fn new(tag: &str, plan_minutes: Option<u32>) -> Self {
        let dir = TempGuard::unique(&format!("stall-{tag}"));
        let repo = dir.join("repo");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "stall@example.invalid"]);
        git(&repo, &["config", "user.name", "stall"]);
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let omp = sambl_test_fakes::copy_fake_agent("omp", &dir.join("bin"));

        let mut daemon = Daemon::in_memory().unwrap();
        daemon.set_worktree_root(dir.join("worktrees"));
        let clock = Arc::new(AtomicU64::new(START));
        let cpu = Arc::new(AtomicU64::new(0));
        daemon.set_clock({
            let clock = Arc::clone(&clock);
            Arc::new(move || clock.load(Ordering::SeqCst))
        });
        daemon.set_cpu_probe({
            let cpu = Arc::clone(&cpu);
            Arc::new(move |_| Some(cpu.load(Ordering::SeqCst)))
        });
        daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "stall".into(),
                root: repo.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run = daemon.journal.runs().unwrap().remove(0);
        daemon
            .journal
            .append(&Event::RunSettingsChanged {
                run_id: run.id.clone(),
                settings: PlanSettings {
                    worker_stall_minutes: plan_minutes,
                    start_policy: StartPolicy::Manual,
                    ..run.settings
                },
            })
            .unwrap();
        daemon
            .journal
            .append(&Event::StageAdded {
                run_id: run.id.clone(),
                stage: Stage {
                    auto_accepted: false,
                    id: StageId("stage-stall".into()),
                    kind: StageKind::Implementor,
                    title: "stuck work".into(),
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
        daemon
            .journal
            .append(&Event::AttemptCreated {
                attempt: StageAttempt {
                    briefed_knowledge: Vec::new(),
                    start_commits: Vec::new(),
                    cloud: None,
                    handover: None,
                    brief_sections: None,
                    id: ATTEMPT.into(),
                    run_id: run.id.clone(),
                    stage_id: StageId("stage-stall".into()),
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
        let binary = omp.to_string_lossy().into_owned();
        daemon
            .spawn_session(
                run.id.clone(),
                PaneId(format!("pane-{ATTEMPT}")),
                "worker · stuck work".into(),
                AgentProfile {
                    skip_permissions: None,
                    permission_mode: None,
                    allowed_tools: Vec::new(),
                    name: "worker".into(),
                    binary: binary.clone(),
                    args: Vec::new(),
                    profile: String::new(),
                    native_session: None,
                    claude_account: None,
                    claude_fork_from: None,
                },
                binary,
                Vec::new(),
                repo.to_string_lossy().into_owned(),
                100,
                30,
                false,
                Some(ATTEMPT.into()),
            )
            .unwrap();
        let agent = daemon
            .journal
            .attempt(ATTEMPT)
            .unwrap()
            .unwrap()
            .agent_id
            .unwrap();
        let typed = Arc::new(Mutex::new(Vec::new()));
        let stdin = std::mem::replace(
            &mut *daemon.ptys[&agent.0].write.lock().unwrap(),
            Box::new(Capture(Arc::clone(&typed))),
        );
        let mut fixture = Self {
            _dir: dir,
            repo,
            daemon,
            clock,
            cpu,
            run_id: run.id,
            agent,
            typed,
            _stdin: stdin,
        };
        fixture.settle();
        fixture.check();
        fixture
    }

    /// Wait until cmd's banner and prompt are in and nothing more arrives.
    fn settle(&self) {
        let ring = self.daemon.scrollback(&self.agent.0).unwrap();
        let end = || ring.lock().unwrap().end;
        let mut last = end();
        let mut quiet = 0;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(25));
            let now = end();
            quiet = if now == last && now > 0 { quiet + 1 } else { 0 };
            last = now;
            if quiet >= 12 {
                return;
            }
        }
        panic!("the worker's output never settled");
    }

    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    /// Run the stall check now.
    fn check(&mut self) -> Vec<u64> {
        self.daemon.check_stalls().unwrap()
    }

    /// Advance to `minutes` after `START` and check.
    fn at(&mut self, minutes: u64) -> Vec<u64> {
        let now = self.clock.load(Ordering::SeqCst);
        let target = START + minutes * MINUTE;
        assert!(target > now, "time runs forward");
        self.advance(target - now);
        self.check()
    }

    /// Output the worker's pane shows, as its PTY would deliver it.
    fn print(&self, text: &str) {
        let ring = self.daemon.scrollback(&self.agent.0).unwrap();
        let mut ring = ring.lock().unwrap();
        ring.bytes.extend(text.as_bytes());
        ring.end += text.len() as u64;
    }

    fn attempt(&self) -> StageAttempt {
        self.daemon.journal.attempt(ATTEMPT).unwrap().unwrap()
    }

    fn stalled(&self) -> bool {
        self.attempt().stalled_since.is_some()
    }

    fn messages_of(&self, kind: &str) -> Vec<OrchestrationMessage> {
        self.daemon
            .journal
            .messages()
            .unwrap()
            .into_iter()
            .filter(|message| message.message_type == kind)
            .collect()
    }

    fn nudges(&self) -> usize {
        self.messages_of(NUDGE_MESSAGE_TYPE).len()
    }

    fn stall_item(&self) -> Option<AttentionItem> {
        self.daemon
            .attention()
            .unwrap()
            .into_iter()
            .find(|item| item.id == worker_stalled_attention_id(ATTEMPT))
    }

    fn typed(&self) -> String {
        String::from_utf8_lossy(&self.typed.lock().unwrap()).into_owned()
    }

    fn commit(&self, name: &str) {
        std::fs::write(self.repo.join(name), name).unwrap();
        git(&self.repo, &["add", "."]);
        git(&self.repo, &["commit", "-q", "-m", name]);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(agent) = self.daemon.snapshot().ok().map(|s| s.agents) {
            for agent in agent {
                let _ = self
                    .daemon
                    .execute(Command::AgentKill { agent_id: agent.id });
            }
        }
        self.daemon = Daemon::in_memory().unwrap();
    }
}

/// The whole path: quiet for 10 minutes, one nudge typed in through the
/// submit path (its echo is no progress), the attention item and the
/// orchestrator's notice 10 minutes later, never a second automatic nudge,
/// and all of it gone at the next sign of progress.
#[test]
fn stalled_worker_is_nudged_once_then_flagged_and_cleared_by_progress() {
    let mut f = Fixture::new("flow", None);
    f.print("\r\nWaiting for your answer: continue? (y/n)\r\n");
    f.at(1);
    assert!(!f.stalled());
    f.at(10);
    assert!(!f.stalled(), "9 minutes since the prompt was printed");
    f.at(11);
    let attempt = f.attempt();
    assert_eq!(
        attempt.stalled_since.as_deref(),
        Some((START + MINUTE).to_string().as_str()),
        "stalled since its last output"
    );
    assert_eq!(f.nudges(), 1);
    let nudge = f.messages_of(NUDGE_MESSAGE_TYPE).remove(0);
    assert_eq!(nudge.to, f.agent.0);
    assert_eq!(nudge.from, "daemon");
    assert_eq!(nudge.attempt_id.as_deref(), Some(ATTEMPT));
    assert_eq!(nudge.body, nudge_text(10));
    let typed = f.typed();
    assert!(
        typed.contains("You have made no visible progress for 10 minutes. If you are blocked, say what you need with sambl message send --to orchestrator. If you are done, report with sambl worker done. Otherwise continue."),
        "{typed:?}"
    );
    assert!(typed.ends_with("\r\n"), "submitted: {typed:?}");
    assert!(f.stall_item().is_none(), "the first window only nudges");

    // The agent's TUI echoes the nudge, wrapped at its width.
    let echo = typed.replace("\r\n", "");
    let wrapped: Vec<String> = echo
        .chars()
        .collect::<Vec<_>>()
        .chunks(37)
        .map(|chunk| chunk.iter().collect())
        .collect();
    f.print(&format!("\r\n> {}\r\n", wrapped.join("\r\n")));
    f.at(15);
    f.at(20);
    assert!(
        f.stalled() && f.stall_item().is_none(),
        "the echo is no progress"
    );

    f.at(21);
    let item = f.stall_item().expect("flagged after a second quiet window");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_WORKER_STALLED));
    assert_eq!(item.attempt_id.as_deref(), Some(ATTEMPT));
    assert_eq!(item.agent_id.as_ref(), Some(&f.agent));
    assert_eq!(item.run_id.as_ref(), Some(&f.run_id));
    assert!(item.label.contains("20 minutes"), "{}", item.label);
    assert!(
        item.screen_lines
            .iter()
            .any(|line| line.contains("continue? (y/n)")),
        "{:?}",
        item.screen_lines
    );
    let notices = f.messages_of("worker_stalled");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].to, "orchestrator");
    assert!(
        notices[0].body.contains("continue? (y/n)"),
        "{}",
        notices[0].body
    );

    for minutes in [31, 41, 61] {
        f.at(minutes);
    }
    assert_eq!(f.nudges(), 1, "nudged once");
    assert_eq!(f.messages_of("worker_stalled").len(), 1);
    assert!(f.stall_item().is_some());
    let snapshot = f.daemon.snapshot().unwrap();
    assert!(snapshot
        .attempts
        .iter()
        .any(|attempt| attempt.id == ATTEMPT && attempt.stalled_since.is_some()));

    // Progress resumes: all clear at once, without waiting for a check.
    f.daemon
        .execute(Command::WorkerHeartbeat {
            run_id: f.run_id.clone(),
            attempt_id: ATTEMPT.into(),
            agent_id: f.agent.clone(),
            heartbeat_at: String::new(),
        })
        .unwrap();
    assert!(!f.stalled());
    assert!(f.stall_item().is_none());
    // And the next stall starts over with a nudge.
    f.at(71);
    assert!(f.stalled());
    assert_eq!(f.nudges(), 2);
}

/// `signal` moves at minute 9 of a quiet worker: without it the worker
/// would be stalled at minute 10. Signals the daemon handles itself count at
/// once; polled ones (output, checkout, CPU) at the next check, minute 10.
fn signal_resets_the_window(tag: &str, signal: impl FnOnce(&mut Fixture)) {
    let mut f = Fixture::new(tag, Some(10));
    f.at(9);
    signal(&mut f);
    f.at(10);
    f.at(18);
    assert!(!f.stalled(), "{tag}: the window restarted");
    assert_eq!(f.nudges(), 0, "{tag}");
    f.at(20);
    assert!(f.stalled(), "{tag}: 10 quiet minutes after it");
    assert_eq!(f.nudges(), 1, "{tag}");
}

#[test]
fn new_output_is_progress() {
    signal_resets_the_window("output", |f| {
        f.print("\x1b[32mCompiling\x1b[0m parser v0.3.1\r\n")
    });
}

#[test]
fn typed_input_is_progress() {
    signal_resets_the_window("input", |f| {
        f.daemon
            .execute(Command::SessionSend {
                agent_id: f.agent.clone(),
                text: "y".into(),
                trace_id: "trace".into(),
                raw: true,
            })
            .unwrap();
    });
}

#[test]
fn a_commit_in_the_checkout_is_progress() {
    signal_resets_the_window("commit", |f| f.commit("b.txt"));
}

#[test]
fn worker_progress_is_progress() {
    signal_resets_the_window("worker-progress", |f| {
        f.daemon
            .execute(Command::WorkerProgress {
                run_id: f.run_id.clone(),
                attempt_id: ATTEMPT.into(),
                agent_id: f.agent.clone(),
                status: StageStatus::Running,
                progress: 0.5,
                done_items: 0,
                total_items: 1,
            })
            .unwrap();
    });
}

#[test]
fn worker_heartbeat_is_progress() {
    signal_resets_the_window("heartbeat", |f| {
        f.daemon
            .execute(Command::WorkerHeartbeat {
                run_id: f.run_id.clone(),
                attempt_id: ATTEMPT.into(),
                agent_id: f.agent.clone(),
                heartbeat_at: String::new(),
            })
            .unwrap();
    });
}

#[test]
fn a_message_from_the_worker_is_progress() {
    signal_resets_the_window("message", |f| {
        f.daemon
            .execute(Command::MessageSend {
                run_id: f.run_id.clone(),
                from: f.agent.0.clone(),
                to: "orchestrator".into(),
                message_type: "note".into(),
                subject: "status".into(),
                body: "halfway".into(),
                stage_id: None,
                attempt_id: Some(ATTEMPT.into()),
                urgent: false,
                forward_of: None,
            })
            .unwrap();
    });
}

#[test]
fn cpu_use_is_progress() {
    signal_resets_the_window("cpu", |f| {
        // A quarter of a core over the minute to the next check.
        f.cpu.fetch_add(MINUTE / 4, Ordering::SeqCst);
    });
}

#[test]
fn a_little_cpu_is_not_progress() {
    let mut f = Fixture::new("idle-cpu", Some(10));
    for minute in 1..=10 {
        // An idle TUI's timer: a second of CPU a minute.
        f.cpu.fetch_add(1_000, Ordering::SeqCst);
        f.at(minute);
    }
    assert!(f.stalled());
}

/// A long build or test run keeps printing new lines: never stalled. A
/// spinner and a timer are not new output, so a hung command is.
#[test]
fn a_long_command_that_keeps_printing_is_not_stalled() {
    let mut f = Fixture::new("long-command", Some(10));
    // Test names are new words; digits are not words.
    let name = |minute: u64| -> String {
        minute
            .to_string()
            .bytes()
            .map(|digit| char::from(b'a' + digit - b'0'))
            .collect()
    };
    for minute in 1..=40 {
        f.print(&format!("test module{}::works ... ok\r\n", name(minute)));
        f.print(&format!("\r\x1b[2K⠙ Running tests… ({minute}m)"));
        f.at(minute);
        assert!(!f.stalled(), "minute {minute}");
    }
    assert_eq!(f.nudges(), 0);
    // Now it hangs: only the spinner and its timer move.
    for minute in 41..=51 {
        f.print(&format!(
            "\r\x1b[2K⠹ Running tests… ({minute}m {}s)",
            minute % 60
        ));
        f.at(minute);
    }
    assert!(f.stalled());
    assert_eq!(f.nudges(), 1);
}

#[test]
fn a_worker_waiting_on_its_question_is_not_stalled() {
    let mut f = Fixture::new("question", Some(10));
    f.daemon
        .execute(Command::MessageSend {
            run_id: f.run_id.clone(),
            from: f.agent.0.clone(),
            to: "orchestrator".into(),
            message_type: ATTENTION_QUESTION.into(),
            subject: "which port?".into(),
            body: "which port?".into(),
            stage_id: Some(StageId("stage-stall".into())),
            attempt_id: Some(ATTEMPT.into()),
            urgent: false,
            forward_of: None,
        })
        .unwrap();
    for minute in [10, 20, 30, 45] {
        f.at(minute);
    }
    assert!(!f.stalled());
    assert_eq!(f.nudges(), 0);
}

#[test]
fn zero_minutes_turns_it_off() {
    let mut f = Fixture::new("off", Some(0));
    for minute in [10, 20, 30, 60] {
        f.at(minute);
    }
    assert!(!f.stalled());
    assert_eq!(f.nudges(), 0);
    // The plan override wins over Settings, and Settings apply without one.
    let run = f.daemon.journal.run(&f.run_id).unwrap().unwrap();
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: f.run_id.clone(),
            settings: PlanSettings {
                worker_stall_minutes: None,
                ..run.settings
            },
        })
        .unwrap();
    let global = f.daemon.journal.global_settings().unwrap();
    f.daemon
        .execute(Command::SettingsSet {
            settings: GlobalSettings {
                worker_stall_minutes: 5,
                ..global
            },
        })
        .unwrap();
    f.at(64);
    assert!(!f.stalled());
    f.at(65);
    assert!(f.stalled(), "5 minutes from Settings");
}

#[test]
fn checks_run_at_most_every_fifteen_seconds() {
    let mut f = Fixture::new("pace", Some(1));
    f.advance(MINUTE);
    f.check();
    assert!(f.stalled());
    f.print("new words appear here\r\n");
    f.advance(STALL_CHECK_MS - 1);
    f.check();
    assert!(f.stalled(), "too soon for another check");
    f.advance(1);
    f.check();
    assert!(!f.stalled());
}

/// "Nudge again" types the nudge once more and keeps the item; "Restart
/// attempt" stops the worker, cancels the attempt (no retry used up) and
/// starts the stage again in a new attempt told to continue from it.
#[test]
fn nudge_again_and_restart_attempt() {
    let mut f = Fixture::new("actions", Some(10));
    f.at(10);
    f.at(20);
    assert!(f.stall_item().is_some());
    f.daemon
        .execute(Command::AttemptNudge {
            attempt_id: ATTEMPT.into(),
        })
        .unwrap();
    assert_eq!(f.nudges(), 2);
    assert_eq!(
        f.typed()
            .matches("no visible progress for 10 minutes")
            .count(),
        2
    );
    assert!(f.stall_item().is_some(), "the item stays until progress");

    // Paused: the stage waits, queued, until the plan resumes.
    f.daemon
        .journal
        .append(&Event::RunPauseChanged {
            run_id: f.run_id.clone(),
            paused: true,
            at: "1".into(),
            by: "user".into(),
            stop_workers: false,
        })
        .unwrap();
    f.daemon
        .execute(Command::AttemptRestart {
            attempt_id: ATTEMPT.into(),
        })
        .unwrap();
    let old = f.attempt();
    assert_eq!(old.status, AttemptStatus::Cancelled);
    assert!(
        old.exit_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("restarted on request")),
        "{:?}",
        old.exit_reason
    );
    assert!(old.stalled_since.is_none());
    assert!(f.stall_item().is_none(), "the attempt ended");
    assert!(!f.daemon.ptys.contains_key(&f.agent.0), "worker stopped");
    let stage = f
        .daemon
        .journal
        .stage(&f.run_id, &StageId("stage-stall".into()))
        .unwrap()
        .unwrap();
    assert_eq!(stage.status, StageStatus::Queued);
    assert!(f
        .daemon
        .execute(Command::AttemptRestart {
            attempt_id: ATTEMPT.into(),
        })
        .is_err());
    assert!(f
        .daemon
        .execute(Command::AttemptNudge {
            attempt_id: ATTEMPT.into(),
        })
        .is_err());
}

#[test]
fn restart_attempt_dispatches_a_new_attempt_that_continues() {
    let mut f = Fixture::new("restart", Some(10));
    f.daemon
        .execute(Command::AttemptRestart {
            attempt_id: ATTEMPT.into(),
        })
        .unwrap();
    let attempts = f.daemon.journal.attempts().unwrap();
    let next = attempts
        .iter()
        .find(|attempt| attempt.number == 2)
        .expect("a new attempt despite the manual start policy");
    assert_eq!(next.stage_id.0, "stage-stall");
    assert!(matches!(
        next.status,
        AttemptStatus::Created | AttemptStatus::Running
    ));
    let stage = f
        .daemon
        .journal
        .stage(&f.run_id, &next.stage_id)
        .unwrap()
        .unwrap();
    let brief = f.daemon.worker_brief(next, &stage).unwrap();
    assert!(
        brief.contains("was stopped and restarted on request"),
        "{brief}"
    );
}

/// Over budget through the regular check (injected clock, live worker): a
/// worker that keeps making progress past 3x its level's budget gets one
/// `over-budget` item and keeps running; a stalled one gets none (stall
/// detection has it).
#[test]
fn a_busy_attempt_over_its_budget_gets_an_item_and_keeps_running() {
    let over_budget = |f: &Fixture| {
        f.daemon
            .attention()
            .unwrap()
            .into_iter()
            .find(|item| item.id == over_budget_attention_id(ATTEMPT))
    };
    // Started on the injected clock, not the wall clock the launch used.
    let restart = |f: &mut Fixture| {
        let attempt = f.attempt();
        assert_eq!(
            attempt.test_level.as_ref().unwrap().level,
            TestLevel::ChangeOnly
        );
        f.daemon
            .journal
            .append(&Event::AttemptStarted {
                attempt_id: ATTEMPT.into(),
                agent_id: attempt.agent_id.clone(),
                started_at: START.to_string(),
                test_level: attempt.test_level.clone(),
            })
            .unwrap();
    };

    let mut f = Fixture::new("budget", Some(10));
    restart(&mut f);
    let heartbeat = |f: &mut Fixture| {
        f.daemon
            .execute(Command::WorkerHeartbeat {
                run_id: f.run_id.clone(),
                attempt_id: ATTEMPT.into(),
                agent_id: f.agent.clone(),
                heartbeat_at: String::new(),
            })
            .unwrap();
    };
    // change-only: 15 minutes, over at 3x = 45.
    for minute in (5..=45).step_by(5) {
        heartbeat(&mut f);
        f.at(minute);
        assert!(over_budget(&f).is_none(), "minute {minute}");
    }
    heartbeat(&mut f);
    f.at(46);
    let item = over_budget(&f).expect("over 3x the budget");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_OVER_BUDGET));
    assert_eq!(item.agent_id.as_ref(), Some(&f.agent));
    assert!(item.label.contains("'stuck work'"), "{}", item.label);
    assert!(!f.stalled());
    assert_eq!(f.attempt().status, AttemptStatus::Running, "never stopped");
    assert!(
        f.daemon.ptys.contains_key(&f.agent.0),
        "its worker still runs"
    );

    // Quiet all along: stalled, so no over-budget item.
    let mut quiet = Fixture::new("budget-quiet", Some(10));
    restart(&mut quiet);
    for minute in [11, 21, 31, 46, 60] {
        quiet.at(minute);
    }
    assert!(quiet.stalled());
    assert!(over_budget(&quiet).is_none());
}

/// Marking a stage failed or skipped by hand stops its worker: a live
/// worker would keep editing a checkout a retry reuses, or commit while
/// the plan lands. Its attempt ends (failed, or cancelled for a skip) with
/// an epoch-ms finish time, and the stopped worker can't report back.
#[test]
fn marking_the_stage_failed_or_skipped_stops_its_worker() {
    for (tag, status, ended) in [
        ("mark-failed", StageStatus::Failed, AttemptStatus::Failed),
        (
            "mark-skipped",
            StageStatus::Skipped,
            AttemptStatus::Cancelled,
        ),
    ] {
        let mut f = Fixture::new(tag, None);
        let stage_id = StageId("stage-stall".into());
        let update = |f: &mut Fixture, status| {
            f.daemon.execute(Command::PlanUpdateStage {
                run_id: f.run_id.clone(),
                stage_id: stage_id.clone(),
                status,
                progress: 0.0,
                done_items: 0,
                total_items: 1,
            })
        };
        if status == StageStatus::Skipped {
            // Running can't be skipped directly; blocked keeps the worker.
            update(&mut f, StageStatus::Blocked).unwrap();
            assert!(f.daemon.ptys.contains_key(&f.agent.0));
        }
        update(&mut f, status).unwrap();
        assert!(
            !f.daemon.ptys.contains_key(&f.agent.0),
            "{tag}: worker stopped"
        );
        let attempt = f.attempt();
        assert_eq!(attempt.status, ended, "{tag}");
        assert!(
            attempt
                .finished_at
                .as_deref()
                .is_some_and(|at| at.parse::<u64>().is_ok()),
            "{tag}: {:?}",
            attempt.finished_at
        );
        assert!(
            attempt
                .exit_reason
                .as_deref()
                .is_some_and(|reason| reason.ends_with("worker stopped")),
            "{tag}: {:?}",
            attempt.exit_reason
        );
        let stage = f
            .daemon
            .journal
            .stage(&f.run_id, &stage_id)
            .unwrap()
            .unwrap();
        assert_eq!(stage.status, status, "{tag}");
        assert!(f
            .daemon
            .execute(Command::WorkerHeartbeat {
                run_id: f.run_id.clone(),
                attempt_id: ATTEMPT.into(),
                agent_id: f.agent.clone(),
                heartbeat_at: "1".into(),
            })
            .is_err());
    }
}

/// A PC asleep for hours is no stall: the timers start over at the resume
/// (`clock`), and a worker quiet for a whole window after it is nudged.
#[test]
fn a_suspend_and_resume_starts_the_stall_window_over() {
    let mut f = Fixture::new("resume", Some(10));
    f.at(5);
    // The lid closes at minute 5 and opens 8 hours later.
    f.advance(8 * 60 * MINUTE);
    f.daemon.note_clock_gap();
    f.check();
    assert!(!f.stalled(), "asleep is not stalled");
    assert_eq!(f.nudges(), 0);
    f.at(8 * 60 + 14);
    assert!(!f.stalled(), "9 minutes since the resume");
    f.at(8 * 60 + 16);
    assert!(f.stalled(), "10 quiet minutes after the resume");
    assert_eq!(f.nudges(), 1);
}

/// What the `StopFailure` hook reports for the fixture limit line
/// (`sambl agent waiting --event limit`, docs/investigations/2026-12-usage-display.md).
fn hit_limit(f: &mut Fixture, window: &str, resets_at: Option<u64>) {
    f.daemon
        .execute(Command::AgentWaiting {
            run_id: f.run_id.clone(),
            agent_id: f.agent.clone(),
            attempt_id: Some(ATTEMPT.into()),
            event: "limit".into(),
            message: "You've hit your session limit · resets 2:46pm (Etc/UTC)".into(),
            context_tokens: None,
            limit: Some(UsageLimit {
                window: window.into(),
                resets_at: resets_at.map(|at| at.to_string()),
                at: String::new(),
            }),
            error: None,
        })
        .unwrap();
}

fn limit_items(f: &Fixture) -> Vec<AttentionItem> {
    f.daemon
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_USAGE_LIMIT))
        .collect()
}

fn pane_limit(f: &Fixture) -> Option<UsageLimit> {
    f.daemon
        .journal
        .pane(&PaneId(format!("pane-{ATTEMPT}")))
        .unwrap()
        .unwrap()
        .usage_limit
}

/// A worker at its usage limit: the pane records the hit, one attention
/// item says when it resets, the same hit reported again raises nothing,
/// and no nudge is typed before the reset. Once it passes, the hit and its
/// item go and a quiet window after it nudges as usual.
#[test]
fn a_worker_at_its_usage_limit_is_not_nudged_until_the_reset() {
    let mut f = Fixture::new("limit", Some(10));
    f.daemon.sleep.roles.duty.tz_offset_minutes = Some(0);
    f.at(1);
    // START is 13:46:40 UTC; the window resets an hour later.
    let resets = START + 60 * MINUTE;
    hit_limit(&mut f, "five_hour", Some(resets));
    let recorded = pane_limit(&f).expect("the pane is limited");
    assert_eq!(recorded.window, "five_hour");
    assert_eq!(recorded.resets_at, Some(resets.to_string()));
    assert_eq!(recorded.at, (START + MINUTE).to_string());
    let items = limit_items(&f);
    assert_eq!(items.len(), 1);
    let pane_id = PaneId(format!("pane-{ATTEMPT}"));
    assert_eq!(items[0].id, usage_limit_attention_id(&pane_id));
    assert_eq!(
        items[0].label,
        "Claude usage limit hit (session) · resets 2:46pm"
    );
    assert_eq!(items[0].pane_id.as_ref(), Some(&pane_id));
    assert_eq!(items[0].agent_id.as_ref(), Some(&f.agent));
    assert_eq!(items[0].attempt_id.as_deref(), Some(ATTEMPT));
    assert_eq!(items[0].run_id.as_ref(), Some(&f.run_id));

    // The same hit again (the pane prompted before the reset): nothing new.
    f.at(2);
    hit_limit(&mut f, "five_hour", Some(resets));
    assert_eq!(pane_limit(&f).unwrap().at, (START + MINUTE).to_string());
    assert_eq!(limit_items(&f).len(), 1);

    // The daemon checks every 15 s; the last check before the reset holds
    // the window until then.
    for minutes in [11, 21, 31, 45, 59] {
        f.at(minutes);
        f.daemon.check_usage_limits().unwrap();
    }
    assert_eq!(f.nudges(), 0, "no nudge before the reset");
    assert!(!f.stalled());
    assert!(pane_limit(&f).is_some());

    f.at(61);
    f.daemon.check_usage_limits().unwrap();
    assert!(pane_limit(&f).is_none(), "the reset passed");
    assert!(limit_items(&f).is_empty());
    assert_eq!(f.nudges(), 0, "the window starts at the reset");
    f.at(68);
    assert_eq!(f.nudges(), 0);
    f.at(70);
    assert_eq!(f.nudges(), 1, "quiet for a window after the reset");
}

/// A hit with an unknown reset holds nudges until the pane works again,
/// over a daemon restart (the hit is read back from the journal); a turn
/// that ends normally clears it and the stall watch counts again.
#[test]
fn an_unknown_reset_holds_nudges_until_the_pane_works_again() {
    let mut f = Fixture::new("limit-unknown", Some(10));
    f.at(1);
    hit_limit(&mut f, "", None);
    assert_eq!(pane_limit(&f).unwrap().resets_at, None);
    let items = limit_items(&f);
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].label,
        "Claude usage limit hit · reset time unknown"
    );
    f.at(11);
    f.at(30);
    // A restarted daemon reads the hit back from the journal.
    f.daemon.usage_limits = Default::default();
    f.daemon.check_usage_limits().unwrap();
    f.at(40);
    assert_eq!(f.nudges(), 0);
    assert_eq!(limit_items(&f).len(), 1);

    // Typed input starts a turn that may hit the same limit: still held.
    f.daemon
        .execute(Command::SessionSend {
            agent_id: f.agent.clone(),
            text: "y".into(),
            trace_id: "trace".into(),
            raw: true,
        })
        .unwrap();
    assert!(pane_limit(&f).is_some(), "typed input is not work");

    f.daemon
        .execute(Command::AgentWaiting {
            run_id: f.run_id.clone(),
            agent_id: f.agent.clone(),
            attempt_id: Some(ATTEMPT.into()),
            event: "stop".into(),
            message: "Continued after the limit.".into(),
            context_tokens: None,
            limit: None,
            error: None,
        })
        .unwrap();
    assert!(pane_limit(&f).is_none(), "a normal turn end clears it");
    assert!(limit_items(&f).is_empty());
    f.at(45);
    assert_eq!(f.nudges(), 0);
    f.at(51);
    assert_eq!(f.nudges(), 1, "counted again from the last held check");
}

/// A worker command from the limited agent is work: the hit is over.
#[test]
fn a_worker_command_clears_the_usage_limit() {
    let mut f = Fixture::new("limit-heartbeat", Some(10));
    f.at(1);
    hit_limit(&mut f, "seven_day", Some(START + 5 * 24 * 60 * MINUTE));
    assert_eq!(limit_items(&f).len(), 1);
    f.daemon
        .execute(Command::WorkerHeartbeat {
            run_id: f.run_id.clone(),
            attempt_id: ATTEMPT.into(),
            agent_id: f.agent.clone(),
            heartbeat_at: String::new(),
        })
        .unwrap();
    assert!(pane_limit(&f).is_none());
    assert!(limit_items(&f).is_empty());
}
