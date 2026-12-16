//! Moving a pane's conversation to another Claude account (`account_move`)
//! with the fake `claude` and two temp config folders: never the user's
//! `~/.claude`, never a login, never a real agent.

use super::*;
use crate::*;
use sambl_natives::scratch::TempGuard;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const START: u64 = 1_800_000_000_000;

struct Fixture {
    dir: TempGuard,
    daemon: Daemon,
    clock: Arc<AtomicU64>,
    default: PathBuf,
    second: PathBuf,
    run_id: RunId,
    cwd: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = TempGuard::unique(&format!("account-move-{tag}"));
        let default = dir.join("default-config");
        let second = dir.join("second-config");
        let third = dir.join("third-config");
        let cwd = dir.join("plan");
        for folder in [&default, &second, &third, &cwd] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(cwd.join("sambl-fake-config-dir.txt"), "").unwrap();
        std::fs::write(cwd.join("sambl-fake-args.txt"), "").unwrap();
        // Set up and signed in, as far as Sambl reads (`claude_setup`);
        // the third folder is not.
        std::fs::write(
            second.join(".claude.json"),
            r#"{"hasCompletedOnboarding":true,"oauthAccount":{"emailAddress":"second@example.test"}}"#,
        )
        .unwrap();
        let clock = Arc::new(AtomicU64::new(START));
        let mut f = Self {
            daemon: Daemon::in_memory().unwrap(),
            dir,
            clock,
            default,
            second,
            run_id: RunId(String::new()),
            cwd,
        };
        f.open();
        f.daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "plan".into(),
                root: f.cwd.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        f.run_id = f.daemon.snapshot().unwrap().runs.last().unwrap().id.clone();
        let account = |id: &str, label: &str, dir: &Path| ClaudeAccount {
            id: id.into(),
            label: label.into(),
            config_dir: Some(dir.to_string_lossy().into_owned()),
            enabled: true,
            added_at: "1".into(),
            enable_when_ready: false,
            cloud_ready: None,
        };
        let before = f.daemon.journal.global_settings().unwrap();
        f.daemon
            .journal
            .append(&Event::GlobalSettingsChanged {
                settings: GlobalSettings {
                    claude_accounts: vec![
                        ClaudeAccount::main(),
                        account("second", "Second", &f.second),
                        account("third", "Third", &third),
                    ],
                    ..before
                },
            })
            .unwrap();
        f
    }

    /// Open (or, as a restart does, open again) the journal.
    fn open(&mut self) {
        self.daemon = Daemon::in_memory().unwrap();
        self.daemon = Daemon::open(&self.dir.join("journal.db")).unwrap();
        self.daemon.claude_config = Some(self.default.clone());
        let clock = Arc::clone(&self.clock);
        self.daemon
            .set_clock(Arc::new(move || clock.load(Ordering::SeqCst)));
    }

    fn restart(&mut self) {
        for pty in self.daemon.ptys.values() {
            let _ = pty.child.lock().unwrap().kill();
        }
        self.open();
    }

    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    fn second_account(&self) -> ClaudeAccountRef {
        ClaudeAccountRef {
            id: "second".into(),
            config_dir: Some(self.second.to_string_lossy().into_owned()),
        }
    }

    /// A transcript for `session` under `config`, as Claude Code writes it.
    fn transcript(config: &Path, session: &str) -> PathBuf {
        let project = config.join("projects").join("C--plan");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join(format!("{session}.jsonl"));
        std::fs::write(&file, "{\"type\":\"user\"}\n").unwrap();
        file
    }

    /// Launch `pane` as a resume of `session` on the default account.
    fn resume_on_default(&mut self, pane: &str, session: &str) -> AgentId {
        let profile = AgentProfile {
            name: "agent".into(),
            binary: "claude".into(),
            args: Vec::new(),
            profile: String::new(),
            native_session: Some(NativeSessionRef {
                version: 1,
                provider: sambl_harness_claude::PROVIDER.into(),
                value: session.into(),
            }),
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            claude_account: None,
            claude_fork_from: None,
        };
        self.daemon
            .spawn_session(
                self.run_id.clone(),
                PaneId(pane.into()),
                "agent".into(),
                profile,
                "claude".into(),
                vec!["--resume".into(), session.into()],
                self.cwd.to_string_lossy().into_owned(),
                80,
                24,
                false,
                None,
            )
            .unwrap();
        self.agent(pane)
    }

    fn agent(&self, pane: &str) -> AgentId {
        self.daemon
            .pane_agent(&PaneId(pane.into()))
            .unwrap()
            .expect("a live agent")
    }

    fn pane(&self, pane: &str) -> Pane {
        self.daemon
            .journal
            .pane(&PaneId(pane.into()))
            .unwrap()
            .unwrap()
    }

    fn profile(&self, pane: &str) -> AgentProfile {
        self.pane(pane).restart.unwrap().profile
    }

    /// The turn of `agent` ended, `event` as the Claude Code hooks report
    /// it (`stop`, or `limit` for a usage limit).
    fn turn_end(&mut self, agent: &AgentId, event: &str) {
        self.daemon
            .execute(Command::AgentWaiting {
                run_id: self.run_id.clone(),
                agent_id: agent.clone(),
                attempt_id: None,
                event: event.into(),
                message: "TL;DR: done.".into(),
                context_tokens: None,
                limit: (event == "limit").then(|| UsageLimit {
                    window: "five_hour".into(),
                    resets_at: Some((START + 3_600_000).to_string()),
                    at: String::new(),
                }),
                error: None,
            })
            .unwrap();
    }

    fn move_to(&mut self, pane: &str, account: &str) -> Result<Vec<u64>, DaemonError> {
        self.daemon.execute(Command::PaneMoveAccount {
            pane_id: PaneId(pane.into()),
            account_id: account.into(),
        })
    }

    /// Each launch's (`CLAUDE_CONFIG_DIR`, argv) once there are `n`.
    fn launches(&self, n: usize) -> Vec<(String, Vec<String>)> {
        let started = Instant::now();
        loop {
            let read = |name: &str| -> Vec<String> {
                std::fs::read_to_string(self.cwd.join(name))
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_string)
                    .collect()
            };
            let dirs = read("sambl-fake-config-dir-seen.txt");
            let args = read("sambl-fake-args-seen.txt");
            if dirs.len() >= n && args.len() >= n {
                return dirs
                    .into_iter()
                    .zip(args)
                    .map(|(dir, args)| (dir, args.split('\t').map(str::to_string).collect()))
                    .collect();
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{dirs:?} {args:?}"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Launches so far (after a short wait for any still starting).
    fn launch_count(&self) -> usize {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::read_to_string(self.cwd.join("sambl-fake-args-seen.txt"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn moves(&self) -> Vec<Event> {
        self.daemon
            .read_after(0, 100_000)
            .unwrap()
            .into_iter()
            .map(|sequenced| sequenced.event)
            .filter(|event| matches!(event, Event::PaneAccountMoved { .. }))
            .collect()
    }

    fn moved_notes(&self) -> Vec<OrchestrationMessage> {
        self.daemon
            .journal
            .messages_of_run(&self.run_id)
            .unwrap()
            .into_iter()
            .filter(|message| message.message_type == ACCOUNT_MOVED_MESSAGE)
            .collect()
    }

    /// Pump until the pane's screen shows `text` (the fake echoes what it
    /// takes: `fake claude got: ...`).
    fn pump_until_shown(&mut self, pane: &str, text: &str) {
        let started = Instant::now();
        loop {
            // Readiness counts on the daemon clock.
            self.advance(500);
            self.daemon.pump_wakes().unwrap();
            let agent = self.agent(pane);
            let tail = self.daemon.tail(&agent, 64 * 1024, None).unwrap();
            if tail["tail"].as_str().unwrap_or_default().contains(text) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{text:?} never shown: {}",
                tail["tail"]
            );
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

/// Every file under `dir` with its size and time: a folder never written
/// reads the same before and after.
fn tree(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                stack.push(path);
            } else {
                files.push((path, meta.len(), meta.modified().unwrap()));
            }
        }
    }
    files.sort();
    files
}

/// The argv tail of a fork of `from` as session `id`.
fn fork_tail(id: &str, from: &Path) -> Vec<String> {
    vec![
        "--session-id".into(),
        id.into(),
        "--fork-session".into(),
        "--resume".into(),
        from.to_string_lossy().into_owned(),
    ]
}

fn ends_with(argv: &[String], tail: &[String]) -> bool {
    argv.len() >= tail.len() && argv[argv.len() - tail.len()..] == *tail
}

/// An idle pane moves at once: it is relaunched under the second account's
/// folder as a new session forked from its transcript, the pane record
/// follows (account, session, fork source), `PaneAccountMoved` records
/// both sessions, the agent is told to go on, and the default folder is
/// never written.
#[test]
fn an_idle_pane_moves_at_once_as_a_fork_into_the_new_folder() {
    let mut f = Fixture::new("idle");
    let old = sambl_harness_claude::new_session_id();
    let transcript = Fixture::transcript(&f.default, &old);
    let agent = f.resume_on_default("pane-a", &old);
    let launches = f.launches(1);
    assert_eq!(launches[0].1.last().unwrap(), &old);
    f.turn_end(&agent, "stop");
    f.advance(MOVE_SETTLE_MS);
    let before = tree(&f.default);

    f.move_to("pane-a", "second").unwrap();

    let launches = f.launches(2);
    let second = f.second.to_string_lossy().into_owned();
    assert_eq!(launches[1].0, second, "launched in the second folder");
    let profile = f.profile("pane-a");
    let new = profile.native_session.clone().unwrap().value;
    assert_ne!(new, old, "a new session");
    assert!(
        ends_with(&launches[1].1, &fork_tail(&new, &transcript)),
        "{:?}",
        launches[1].1
    );
    assert_eq!(profile.claude_account, Some(f.second_account()));
    assert_eq!(
        profile.claude_fork_from.as_deref(),
        Some(transcript.to_string_lossy().as_ref())
    );
    let pane = f.pane("pane-a");
    assert_eq!(pane.account_move, None);
    assert_ne!(f.agent("pane-a"), agent, "a new agent in the same pane");
    match f.moves().as_slice() {
        [Event::PaneAccountMoved {
            pane_id,
            from,
            to,
            from_session,
            to_session,
            ..
        }] => {
            assert_eq!(pane_id.0, "pane-a");
            assert_eq!(*from, ClaudeAccountRef::main());
            assert_eq!(*to, f.second_account());
            assert_eq!(*from_session, old);
            assert_eq!(*to_session, new);
        }
        other => panic!("{other:?}"),
    }
    let notes = f.moved_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].to, f.agent("pane-a").0);
    assert!(
        notes[0].body.contains("from Claude account Main to Second"),
        "{}",
        notes[0].body
    );
    assert!(notes[0].body.contains("Continue where you stopped"));
    f.pump_until_shown(
        "pane-a",
        &format!(
            "got: [Sambl message {}] account_moved from daemon: Moved to Claude account Second Sambl moved this conversation",
            notes[0].id
        ),
    );
    assert_eq!(tree(&f.default), before, "the old folder was never written");
    assert_eq!(
        std::fs::read_to_string(&transcript).unwrap(),
        "{\"type\":\"user\"}\n"
    );
}

/// A busy pane's move waits: asked mid-turn it is only recorded; the
/// pane moves once its turn ended and settled, not before.
#[test]
fn a_busy_pane_moves_only_after_its_turn_ends() {
    let mut f = Fixture::new("busy");
    let old = sambl_harness_claude::new_session_id();
    let transcript = Fixture::transcript(&f.default, &old);
    let agent = f.resume_on_default("pane-b", &old);
    f.launches(1);
    f.daemon.pump_wakes().unwrap();
    // Mid-turn: a prompt was submitted.
    f.daemon.set_activity(
        &agent,
        &PaneId("pane-b".into()),
        crate::activity::Activity::Working,
    );
    let before = tree(&f.default);

    f.move_to("pane-b", "second").unwrap();
    let pending = f.pane("pane-b").account_move.expect("the move waits");
    assert_eq!(pending.to, f.second_account());
    f.advance(10_000);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.launch_count(), 1, "never moved mid-turn");
    assert_eq!(f.agent("pane-b"), agent);

    f.turn_end(&agent, "stop");
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.launch_count(), 1, "the turn end is still settling");
    f.advance(MOVE_SETTLE_MS);
    f.daemon.pump_wakes().unwrap();

    let launches = f.launches(2);
    assert_eq!(launches[1].0, f.second.to_string_lossy());
    let new = f.profile("pane-b").native_session.unwrap().value;
    assert!(ends_with(&launches[1].1, &fork_tail(&new, &transcript)));
    assert_eq!(f.pane("pane-b").account_move, None);
    assert_eq!(f.moves().len(), 1);
    assert_eq!(tree(&f.default), before, "the old folder was never written");
}

/// A message sent while a move waits for the turn end is not typed into
/// the agent the pane leaves (at a limit it would start one refused turn
/// after another and the pane never settled to move, as in the real
/// two-account check): it waits and goes to the moved agent.
#[test]
fn a_message_for_a_pane_whose_move_waits_goes_to_the_moved_agent() {
    let mut f = Fixture::new("held-message");
    let old = sambl_harness_claude::new_session_id();
    Fixture::transcript(&f.default, &old);
    let agent = f.resume_on_default("pane-m", &old);
    f.launches(1);
    f.daemon.pump_wakes().unwrap();
    f.daemon.set_activity(
        &agent,
        &PaneId("pane-m".into()),
        crate::activity::Activity::Working,
    );
    f.move_to("pane-m", "second").unwrap();
    f.turn_end(&agent, "limit");

    let body = "what is the code word";
    f.daemon
        .execute(Command::MessageSend {
            run_id: f.run_id.clone(),
            from: "user".into(),
            to: agent.0.clone(),
            message_type: "message".into(),
            subject: String::new(),
            body: body.into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        })
        .unwrap();
    // Past the turn-end settle (2 s), before the move's (3 s): when the
    // message used to be typed.
    f.advance(2_500);
    f.daemon.pump_wakes().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let tail = f.daemon.tail(&agent, 64 * 1024, None).unwrap();
    assert!(
        !tail["tail"].as_str().unwrap_or_default().contains(body),
        "typed into the agent it leaves: {}",
        tail["tail"]
    );
    assert!(f.daemon.has_pending_for(&PaneId("pane-m".into())).unwrap());

    f.advance(MOVE_SETTLE_MS);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.launches(2)[1].0, f.second.to_string_lossy());
    assert_ne!(f.agent("pane-m"), agent);
    f.pump_until_shown("pane-m", body);
}

/// A turn cut off by a usage limit ends the turn: the pane moves, the old
/// account's limit leaves the pane, and the agent is told to continue the
/// interrupted task.
#[test]
fn a_pane_at_a_usage_limit_moves_and_continues_the_interrupted_task() {
    let mut f = Fixture::new("limit");
    let old = sambl_harness_claude::new_session_id();
    Fixture::transcript(&f.default, &old);
    let agent = f.resume_on_default("pane-l", &old);
    f.launches(1);
    f.turn_end(&agent, "limit");
    assert!(f.pane("pane-l").usage_limit.is_some());
    f.advance(MOVE_SETTLE_MS);

    f.move_to("pane-l", "second").unwrap();

    assert_eq!(f.launches(2)[1].0, f.second.to_string_lossy());
    assert_eq!(
        f.pane("pane-l").usage_limit,
        None,
        "Main's limit is not Second's"
    );
    let notes = f.moved_notes();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0]
            .body
            .contains("cut off by Main's usage limit: continue the interrupted task"),
        "{}",
        notes[0].body
    );
}

/// A sleeping pane's move waits for its wake, which resumes it on the new
/// account as a fork, never in the old folder.
#[test]
fn a_sleeping_pane_moves_at_its_wake() {
    let mut f = Fixture::new("sleep");
    let old = sambl_harness_claude::new_session_id();
    let transcript = Fixture::transcript(&f.default, &old);
    f.resume_on_default("pane-s", &old);
    f.launches(1);
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-s".into()),
        })
        .unwrap();
    let before = tree(&f.default);

    f.move_to("pane-s", "second").unwrap();
    assert!(
        f.pane("pane-s").account_move.is_some(),
        "waits for the wake"
    );
    assert!(
        f.pane("pane-s").sleeping.is_some(),
        "the move wakes nothing"
    );
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.launch_count(), 1);

    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-s".into()),
            fresh: false,
        })
        .unwrap();

    let launches = f.launches(2);
    assert_eq!(launches[1].0, f.second.to_string_lossy());
    let profile = f.profile("pane-s");
    let new = profile.native_session.clone().unwrap().value;
    assert_ne!(new, old);
    assert!(ends_with(&launches[1].1, &fork_tail(&new, &transcript)));
    assert_eq!(profile.claude_account, Some(f.second_account()));
    assert_eq!(f.pane("pane-s").account_move, None);
    assert_eq!(f.moves().len(), 1);
    assert_eq!(f.moved_notes().len(), 1);
    assert_eq!(tree(&f.default), before, "the old folder was never written");
}

/// After a move, a daemon restart resumes the pane on the new account: as
/// the same fork while the new session has no transcript yet, then from
/// its own transcript in the new folder. The old folder is never written.
#[test]
fn a_restart_after_a_move_resumes_on_the_new_account() {
    let mut f = Fixture::new("restart");
    let old = sambl_harness_claude::new_session_id();
    let transcript = Fixture::transcript(&f.default, &old);
    let agent = f.resume_on_default("pane-r", &old);
    f.launches(1);
    f.turn_end(&agent, "stop");
    f.advance(MOVE_SETTLE_MS);
    f.move_to("pane-r", "second").unwrap();
    f.launches(2);
    let new = f.profile("pane-r").native_session.unwrap().value;
    let before = tree(&f.default);
    let second = f.second.to_string_lossy().into_owned();

    // Killed before the new session wrote its transcript: forked again.
    f.restart();
    assert_eq!(f.profile("pane-r").claude_account, Some(f.second_account()));
    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-r".into()),
            fresh: false,
        })
        .unwrap();
    let launches = f.launches(3);
    assert_eq!(launches[2].0, second);
    assert!(
        ends_with(&launches[2].1, &fork_tail(&new, &transcript)),
        "{:?}",
        launches[2].1
    );
    assert_eq!(f.profile("pane-r").native_session.unwrap().value, new);

    // Once it has its own transcript there, a plain resume of it.
    Fixture::transcript(&f.second, &new);
    f.restart();
    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-r".into()),
            fresh: false,
        })
        .unwrap();
    let launches = f.launches(4);
    assert_eq!(launches[3].0, second);
    assert!(
        ends_with(&launches[3].1, &["--resume".to_string(), new.clone()]),
        "{:?}",
        launches[3].1
    );
    assert!(!launches[3].1.contains(&"--fork-session".to_string()));
    let profile = f.profile("pane-r");
    assert_eq!(profile.claude_account, Some(f.second_account()));
    assert_eq!(profile.native_session.unwrap().value, new);
    assert_eq!(f.moves().len(), 1, "one move, however often it resumed");
    assert_eq!(tree(&f.default), before, "the old folder was never written");
}

/// Refused: an account that is not set up and signed in, an unknown one,
/// a pane without a conversation, and a pane's own account with nothing
/// waiting; its own account calls off a waiting move.
#[test]
fn moves_are_refused_for_a_not_ready_account_and_a_pane_without_a_conversation() {
    let mut f = Fixture::new("refused");
    let old = sambl_harness_claude::new_session_id();
    Fixture::transcript(&f.default, &old);
    let agent = f.resume_on_default("pane-x", &old);
    f.launches(1);

    let not_ready = f.move_to("pane-x", "third").unwrap_err().to_string();
    assert!(not_ready.contains("needs setup"), "{not_ready}");
    let unknown = f.move_to("pane-x", "nobody").unwrap_err().to_string();
    assert!(
        unknown.contains("unknown Claude account nobody"),
        "{unknown}"
    );
    let own = f.move_to("pane-x", "main").unwrap_err().to_string();
    assert!(own.contains("already"), "{own}");

    // Busy, so it waits; its own account calls it off.
    f.daemon.set_activity(
        &agent,
        &PaneId("pane-x".into()),
        crate::activity::Activity::Working,
    );
    f.move_to("pane-x", "second").unwrap();
    assert!(f.pane("pane-x").account_move.is_some());
    f.move_to("pane-x", "main").unwrap();
    assert_eq!(f.pane("pane-x").account_move, None);
    f.turn_end(&agent, "stop");
    f.advance(MOVE_SETTLE_MS);
    f.daemon.pump_wakes().unwrap();
    assert_eq!(f.launch_count(), 1, "a called-off move never happens");

    // No transcript anywhere: nothing to carry.
    let empty = sambl_harness_claude::new_session_id();
    f.resume_on_default("pane-empty", &empty);
    let none = f.move_to("pane-empty", "second").unwrap_err().to_string();
    assert!(none.contains("no Claude conversation yet"), "{none}");
    assert!(f.moves().is_empty());
}
