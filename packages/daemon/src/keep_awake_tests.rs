//! Keep-awake roles (ADR-008 amendment of 2026-11-15): the Coordinator's
//! pane starts once the daemon serves, restarts after an exit with backoff,
//! never idle-sleeps, takes messages at once, is refreshed into a fresh
//! conversation daily, at its conversation size and after turns of unknown
//! size (only when idle, its state file
//! saved first), gives up after three failed starts and stays within its
//! wake budget. Test fakes and an injectable clock, never a real agent.

use crate::keep_awake::*;
use crate::role_panes_tests::{Fixture, MINUTE};
use crate::*;

/// A fixture at local time 08:00 (UTC offset 0) whose daemon serves.
fn served(tag: &str) -> Fixture {
    let mut f = Fixture::new(tag);
    f.daemon.sleep.roles.duty.tz_offset_minutes = Some(0);
    f.daemon.arm_keep_awake();
    f
}

/// One look of the keep-awake pump (it looks every 2 s).
fn tick(f: &mut Fixture) {
    f.advance(3_000);
    f.pump();
    // Fakes draw their input box in real time.
    std::thread::sleep(std::time::Duration::from_millis(25));
}

/// Pump until the Coordinator's pane runs a new agent other than `old`.
fn until_new_agent(f: &mut Fixture, old: Option<&AgentId>) -> AgentId {
    for _ in 0..200 {
        if let Some(agent) = f.agent().filter(|agent| Some(agent) != old) {
            return agent;
        }
        tick(f);
    }
    panic!("no new Coordinator agent after {old:?}");
}

/// Pump until the agent is ready and its input box idle and empty.
fn until_idle(f: &mut Fixture, agent: &AgentId) {
    for _ in 0..200 {
        let waking = f.daemon.sleep.waking.contains_key(&f.pane_id().0);
        if !waking && f.daemon.input_hold(agent).is_none() {
            return;
        }
        tick(f);
    }
    panic!("{} never sat idle at its input box", agent.0);
}

fn reason(f: &Fixture) -> Option<String> {
    f.coordinator().last_wake.and_then(|wake| wake.reason)
}

fn item(f: &Fixture) -> Option<AttentionItem> {
    let id = format!("role-wake-failed:{}", f.pane_id().0);
    f.daemon
        .journal
        .attention()
        .unwrap()
        .into_iter()
        .find(|item| item.id == id)
}

#[derive(Default)]
struct Edit {
    keep_awake: Option<bool>,
    refresh_at: Option<&'static str>,
    refresh_turns: Option<u32>,
    refresh_tokens: Option<u64>,
    budget_wakes: Option<u32>,
}

fn edit(f: &mut Fixture, edit: Edit) -> Result<Vec<u64>, DaemonError> {
    f.daemon.execute(Command::RoleEdit {
        workspace_id: f.workspace.clone(),
        role_id: COORDINATOR_ROLE.into(),
        name: None,
        charter: None,
        subscriptions: None,
        batch_minutes: None,
        model: None,
        budget_wakes: edit.budget_wakes,
        budget_tokens: None,
        stale_after_days: None,
        idle_minutes: None,
        keep_awake: edit.keep_awake,
        memory_dir: None,
        refresh_at: edit.refresh_at.map(str::to_string),
        refresh_turns: edit.refresh_turns,
        refresh_tokens: edit.refresh_tokens,
        by: None,
    })
}

/// The Stop hook of `agent`'s turn, reporting no conversation size (as
/// omp's turn ends or an unreadable transcript).
fn turn_end(f: &mut Fixture, agent: &AgentId) {
    sized_turn_end(f, agent, None);
}

/// The Stop hook of `agent`'s turn with the conversation's size.
fn sized_turn_end(f: &mut Fixture, agent: &AgentId, context_tokens: Option<u64>) {
    f.daemon
        .execute(Command::AgentWaiting {
            run_id: role_panes::role_run_id(&f.workspace, COORDINATOR_ROLE),
            agent_id: agent.clone(),
            attempt_id: None,
            event: "stop".into(),
            message: "done".into(),
            context_tokens,
            limit: None,
            error: None,
        })
        .unwrap();
}

fn kill(f: &mut Fixture, agent: &AgentId) {
    f.daemon
        .execute(Command::AgentKill {
            agent_id: agent.clone(),
        })
        .unwrap();
    assert!(f.agent().is_none());
}

/// Nothing starts before the daemon serves; then the Coordinator starts
/// fresh with its wake brief, and after its agent exited it starts again
/// once the backoff passed.
#[test]
fn a_coordinator_starts_once_the_daemon_serves_and_again_after_it_exits() {
    let mut f = Fixture::new("keep-start");
    f.daemon.sleep.roles.duty.tz_offset_minutes = Some(0);
    assert!(f.coordinator().keeps_awake(), "on for the Coordinator");
    for _ in 0..3 {
        tick(&mut f);
    }
    assert!(f.agent().is_none(), "never before the daemon serves");
    // A test daemon serving without SAMBL_TEST_KEEP_AWAKE leaves it off.
    if std::env::var_os(KEEP_AWAKE_TEST_ENV).is_none() {
        f.daemon.arm_keep_awake_on_serve();
        tick(&mut f);
        assert!(f.agent().is_none(), "off in a test daemon");
    }

    f.daemon.arm_keep_awake();
    f.pump();
    let first = f.agent().expect("started once the daemon serves");
    let wake = f.coordinator().last_wake.unwrap();
    assert_eq!(wake.reason.as_deref(), Some(ROLE_WAKE_STARTED));
    assert!(wake.messages.is_empty());
    assert_eq!((wake.day.as_str(), wake.day_wakes), ("2027-01-15", 1));
    let brief = f.brief();
    assert!(brief.contains("Your pane stays awake"), "{brief}");
    assert!(brief.contains("you were started (started)"), "{brief}");
    let pane = f.daemon.pane(&f.pane_id()).unwrap();
    assert!(!pane
        .restart
        .unwrap()
        .profile
        .args
        .iter()
        .any(|arg| arg == "--resume"));

    // It ran a while, then its agent exited: restarted after 10 s.
    f.advance(2 * MINUTE);
    tick(&mut f);
    assert_eq!(f.agent().as_ref(), Some(&first), "one agent while it lives");
    kill(&mut f, &first);
    tick(&mut f);
    assert!(f.agent().is_none(), "the backoff first");
    f.advance(BACKOFF_MS[0] - 3_000);
    f.pump();
    assert!(f.agent().is_none());
    f.advance(4_000);
    f.pump();
    let second = f.agent().expect("restarted after its backoff");
    assert_ne!(second, first, "a fresh conversation");
    let wake = f.coordinator().last_wake.unwrap();
    assert_eq!(wake.reason.as_deref(), Some(ROLE_WAKE_RESTARTED));
    assert_eq!(wake.day_wakes, 2);
}

/// Which workspaces keep a pane is read again at the next look after a
/// plan is (un)archived or created, not up to `ACTIVE_EVERY_MS` later: a
/// new workspace's Coordinator starts within a look of its first plan.
#[test]
fn a_workspace_gets_its_pane_at_the_next_look_after_its_plans_change() {
    let mut f = served("keep-active");
    let archive = |f: &mut Fixture, archived: bool| {
        f.daemon
            .execute(Command::RunSetArchived {
                run_id: f.plan.clone(),
                archived,
            })
            .unwrap();
    };
    archive(&mut f, true);
    tick(&mut f);
    assert!(f.agent().is_none(), "all its plans archived: no pane");
    archive(&mut f, false);
    tick(&mut f);
    let first = f
        .agent()
        .expect("started at the next look after the unarchive");

    // A plan in a new workspace: its Coordinator starts at the next look too.
    let root =
        std::path::Path::new(&f.daemon.journal.runs().unwrap()[0].root).with_file_name("ws-new");
    std::fs::create_dir_all(&root).unwrap();
    let seqs = f
        .daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: "new".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = RunId(
        f.daemon.created_ids(&seqs)["run_id"]
            .as_str()
            .unwrap()
            .into(),
    );
    let pane = role_panes::role_pane_id(
        &workspace_key(&root.to_string_lossy(), &run),
        COORDINATOR_ROLE,
    );
    tick(&mut f);
    assert!(
        f.daemon.pane_agent(&pane).unwrap().is_some(),
        "the new workspace's Coordinator started at the next look"
    );
    assert_eq!(f.agent(), Some(first), "the first one kept running");
}

/// Neither the role's idle minutes nor the global idle sleep put a
/// keep-awake pane to sleep; switched off, it sleeps by the idle rule and
/// is not started again.
#[test]
fn a_keep_awake_pane_never_idle_sleeps_until_keep_awake_is_switched_off() {
    let mut f = served("keep-idle");
    f.pump();
    let agent = f.agent().expect("started");
    let pane = f.daemon.pane(&f.pane_id()).unwrap();
    assert_eq!(f.daemon.role_idle_minutes(&pane), None);
    f.advance(3 * 60 * MINUTE);
    f.daemon.sleep_idle_panes().unwrap();
    tick(&mut f);
    assert_eq!(
        f.agent().as_ref(),
        Some(&agent),
        "still awake after 3 hours"
    );
    assert!(f.daemon.pane(&f.pane_id()).unwrap().sleeping.is_none());

    edit(
        &mut f,
        Edit {
            keep_awake: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(f.coordinator().keep_awake, Some(false));
    assert_eq!(f.daemon.role_idle_minutes(&pane), Some(ROLE_IDLE_MINUTES));
    f.advance(3 * MINUTE);
    f.daemon.sleep_idle_panes().unwrap();
    assert!(f.agent().is_none(), "asleep by the idle rule");
    for _ in 0..5 {
        tick(&mut f);
    }
    assert!(f.agent().is_none(), "not started again");
}

/// While awake, a message is typed into its live pane through the pane
/// queue at once: no batch window, no urgency, no new conversation.
#[test]
fn a_message_to_an_awake_coordinator_is_typed_at_once() {
    let mut f = served("keep-message");
    f.pump();
    let agent = f.agent().expect("started");
    until_idle(&mut f, &agent);
    let wake_at = f.coordinator().last_wake.unwrap().at;
    let sent_at = f.daemon.now();
    let sent = f
        .send("user", "coordinator", "Which plan first?", false)
        .unwrap();
    assert!(!f.message(&sent).urgent());
    for _ in 0..200 {
        if f.message(&sent).delivered_at.is_some() {
            break;
        }
        f.advance(500);
        f.pump();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        f.message(&sent).delivered_at.is_some(),
        "typed into its pane"
    );
    assert!(
        f.daemon.now() - sent_at < 5 * MINUTE,
        "within its batch window: no batch wait"
    );
    assert_eq!(f.agent().as_ref(), Some(&agent), "the same conversation");
    assert_eq!(f.coordinator().last_wake.unwrap().at, wake_at, "no wake");
}

/// After `refresh_turns` turns of unknown size the pane is replaced by a
/// fresh conversation, but only once it sits idle: its state file is read back
/// first, so the new brief shows it.
#[test]
fn a_turn_refresh_waits_for_idle_and_saves_the_state_file_first() {
    let mut f = served("keep-turns");
    edit(
        &mut f,
        Edit {
            refresh_turns: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    f.pump();
    let first = f.agent().expect("started");
    until_idle(&mut f, &first);
    // The user types into its box and leaves the text there.
    f.daemon
        .execute(Command::SessionSend {
            agent_id: first.clone(),
            text: "draft".into(),
            trace_id: "t".into(),
            raw: true,
        })
        .unwrap();
    for _ in 0..200 {
        if matches!(f.daemon.input_hold(&first), Some(deliver::Hold::Typed)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    turn_end(&mut f, &first);
    turn_end(&mut f, &first);
    let path = f.daemon.role_state_file(&f.workspace, COORDINATOR_ROLE);
    let today = knowledge::date_of(&Daemon::now_millis().to_string());
    std::fs::write(
        &path,
        format!(
            "## Facts\n- Refreshed fact.\n  verified: {today}\n\n## Decisions\n\n## Open items\n"
        ),
    )
    .unwrap();
    for _ in 0..5 {
        tick(&mut f);
    }
    assert_eq!(f.agent().as_ref(), Some(&first), "held text: not idle");
    assert!(f.coordinator().state.is_none(), "not saved yet");

    f.daemon
        .execute(Command::SessionSend {
            agent_id: first.clone(),
            text: "\r".into(),
            trace_id: "t".into(),
            raw: true,
        })
        .unwrap();
    let second = until_new_agent(&mut f, Some(&first));
    assert_eq!(reason(&f).as_deref(), Some(ROLE_WAKE_TURN_REFRESH));
    let state = f.coordinator().state.expect("read back before the refresh");
    assert_eq!(state.by, COORDINATOR_ROLE);
    assert!(state.body.contains("Refreshed fact."));
    assert!(
        f.brief().contains("- Refreshed fact."),
        "the new brief has it"
    );
    assert!(f.daemon.pane(&f.pane_id()).unwrap().sleeping.is_none());
    // A fresh count: one more turn is no refresh.
    until_idle(&mut f, &second);
    turn_end(&mut f, &second);
    for _ in 0..5 {
        tick(&mut f);
    }
    assert_eq!(f.agent().as_ref(), Some(&second));
}

/// Once a turn end reports a conversation of `refresh_tokens` or more the
/// pane is refreshed; turns that report their size never count towards
/// `refresh_turns` (the backstop for turns of unknown size), and the
/// fresh conversation starts its size and turns from nothing.
#[test]
fn a_size_refresh_follows_the_reported_conversation_size_not_its_turns() {
    let mut f = served("keep-size");
    edit(
        &mut f,
        Edit {
            refresh_turns: Some(2),
            refresh_tokens: Some(50_000),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(f.coordinator().refresh_tokens, 50_000);
    f.pump();
    let first = f.agent().expect("started");
    until_idle(&mut f, &first);
    for tokens in [12_000, 30_000, 41_000, 49_999] {
        sized_turn_end(&mut f, &first, Some(tokens));
    }
    turn_end(&mut f, &first);
    for _ in 0..5 {
        tick(&mut f);
    }
    assert_eq!(
        f.agent().as_ref(),
        Some(&first),
        "five turns, one of unknown size, below 50k: no refresh"
    );

    sized_turn_end(&mut f, &first, Some(50_000));
    let second = until_new_agent(&mut f, Some(&first));
    assert_eq!(reason(&f).as_deref(), Some(ROLE_WAKE_SIZE_REFRESH));
    assert_eq!(f.coordinator().last_wake.unwrap().day_wakes, 2);

    // A fresh conversation: the old size and turn left nothing behind.
    until_idle(&mut f, &second);
    sized_turn_end(&mut f, &second, Some(8_000));
    turn_end(&mut f, &second);
    for _ in 0..5 {
        tick(&mut f);
    }
    assert_eq!(f.agent().as_ref(), Some(&second), "small and one turn");
    // The backstop: a second turn of unknown size refreshes it.
    turn_end(&mut f, &second);
    until_new_agent(&mut f, Some(&second));
    assert_eq!(reason(&f).as_deref(), Some(ROLE_WAKE_TURN_REFRESH));
}

/// The Claude Code session the Coordinator's pane runs (its restart
/// profile), whose transcript a refresh reads.
fn session_of(f: &Fixture) -> String {
    f.daemon
        .pane(&f.pane_id())
        .unwrap()
        .restart
        .and_then(|restart| restart.profile.native_session)
        .expect("a Claude Code session")
        .value
}

/// A fake transcript of `session` under the fixture's Claude config.
fn write_transcript(config: &std::path::Path, session: &str, lines: &[serde_json::Value]) {
    let project = config.join("projects").join("C--roles-coordinator");
    std::fs::create_dir_all(&project).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(project.join(format!("{session}.jsonl")), text).unwrap();
}

fn said(role: &str, text: &str) -> serde_json::Value {
    match role {
        "user" => serde_json::json!({"type": "user", "message": {"role": "user", "content": text}}),
        _ => {
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
        }
    }
}

/// The block of a wake brief carried over from the old conversation.
fn carried(brief: &str) -> Option<&str> {
    let start = brief.find(crate::recent_chat::RECENT_CHAT_HEADING)?;
    let rest = &brief[start..];
    let end = rest.find("\n## Messages").unwrap_or(rest.len());
    Some(&rest[..end])
}

/// A refresh (here the turn backstop) and a restart after an exit put the
/// last exchanges with the user of the old conversation into the new
/// brief: read from its Claude Code transcript, newest last, cut to the
/// cap, without the wake brief or messages from plans and the daemon. A
/// conversation without a transcript adds nothing.
#[test]
fn a_refresh_carries_the_last_exchanges_with_the_user_into_the_new_brief() {
    let mut f = served("keep-recent");
    let config = sambl_natives::scratch::TempGuard::unique("keep-recent-claude");
    f.daemon.claude_config = Some(config.to_path_buf());
    edit(
        &mut f,
        Edit {
            refresh_turns: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    // Claude Code panes (the fake): a session ID per conversation.
    let mut settings = f.daemon.journal.global_settings().unwrap();
    settings.default_cli = AgentCli::Claude;
    f.daemon.execute(Command::SettingsSet { settings }).unwrap();
    f.pump();
    let first = f.agent().expect("started");
    assert!(carried(&f.brief()).is_none(), "a first start has none");
    let mut lines = vec![
        said("user", "[Sambl] You are Coordinator (role:coordinator) ..."),
        said("assistant", "Started; nothing waiting."),
        said("user", "Oldest ask: tidy the board"),
        said("assistant", "Tidied."),
    ];
    // Long exchanges, so only the newest fit in the cap.
    for index in 0..30 {
        lines.push(said(
            "user",
            &format!("Question {index}: {}", "why ".repeat(30)),
        ));
        lines.push(said(
            "assistant",
            &format!("Answer {index}: {}", "because ".repeat(15)),
        ));
    }
    lines.push(said(
        "user",
        "[Sambl message message-90] plan_landed from daemon: Plan landed\nrun-4 landed.",
    ));
    lines.push(said("assistant", "Noted run-4."));
    lines.push(said("user", "Release on Fridays only"));
    lines.push(said(
        "assistant",
        "Saved as a rule: releases on Fridays only.",
    ));
    write_transcript(&config, &session_of(&f), &lines);
    until_idle(&mut f, &first);
    turn_end(&mut f, &first);
    let second = until_new_agent(&mut f, Some(&first));
    assert_eq!(reason(&f).as_deref(), Some(ROLE_WAKE_TURN_REFRESH));
    let brief = f.brief();
    let block = carried(&brief).unwrap_or_else(|| panic!("carried over: {brief}"));
    assert!(block.contains("save what matters to your state file"));
    assert!(
        block.trim_end().ends_with(
            "- User: Release on Fridays only\n- You: Saved as a rule: releases on Fridays only."
        ),
        "newest last: {block}"
    );
    assert!(block.contains("- User: Question 29: why why"), "{block}");
    assert!(block.contains("(older lines left out)"));
    assert!(!block.contains("Oldest ask"), "cut to the cap: {block}");
    assert!(!block.contains("You are Coordinator"), "not the old brief");
    assert!(!block.contains("run-4"), "not the daemon's messages");
    let exchanges = block.split_once("(older lines left out)").unwrap().1;
    assert!(
        exchanges.len() <= crate::recent_chat::RECENT_CHAT_MAX,
        "{}",
        exchanges.len()
    );
    // The block sits before the messages and after the state file.
    assert!(brief.find("## Your state file").unwrap() < brief.find(block).unwrap());

    // Its agent exits: the restart carries what it said.
    let session = session_of(&f);
    write_transcript(
        &config,
        &session,
        &[
            said("user", "[Sambl] You are Coordinator ..."),
            said("user", "Promise: Acme gets the export by Monday"),
            said("assistant", "Saved as a promise, due Monday."),
        ],
    );
    // It wrote the promise to its state file mid-turn, then died: no Stop
    // hook, no `sambl role save`.
    let path = f.daemon.role_state_file(&f.workspace, COORDINATOR_ROLE);
    let today = knowledge::date_of(&Daemon::now_millis().to_string());
    std::fs::write(
        &path,
        format!("## Facts\n- Acme gets the export by Monday.\n  verified: {today}\n\n## Decisions\n\n## Open items\n"),
    )
    .unwrap();
    let saved = f.coordinator().state.map(|state| state.version);
    f.advance(2 * MINUTE);
    kill(&mut f, &second);
    let third = until_new_agent(&mut f, Some(&second));
    assert_eq!(reason(&f).as_deref(), Some(ROLE_WAKE_RESTARTED));
    let state = f.coordinator().state.expect("read back when it exited");
    assert_ne!(Some(state.version), saved);
    assert!(state.body.contains("Acme gets the export by Monday."));
    let brief = f.brief();
    assert!(
        brief.contains("- Acme gets the export by Monday."),
        "the restart's brief has it"
    );
    let block = carried(&brief).unwrap_or_else(|| panic!("carried over: {brief}"));
    assert!(block.contains("- User: Promise: Acme gets the export by Monday\n- You: Saved as a promise, due Monday."), "{block}");
    assert!(
        !block.contains("Fridays"),
        "only the replaced conversation's"
    );

    // No transcript (Claude writes it with the first exchange): nothing.
    until_idle(&mut f, &third);
    turn_end(&mut f, &third);
    until_new_agent(&mut f, Some(&third));
    assert!(carried(&f.brief()).is_none(), "{}", f.brief());
}

/// An omp pane's refresh reads the newest session file of its session
/// folder before the new conversation moves the folder aside.
#[test]
fn an_omp_refresh_carries_the_last_exchanges_from_its_session_file() {
    let mut f = served("keep-recent-omp");
    edit(
        &mut f,
        Edit {
            refresh_turns: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    f.pump();
    let first = f.agent().expect("started");
    let dir = f
        .daemon
        .pane_session_dir(&f.pane_id())
        .unwrap()
        .expect("omp sessions");
    std::fs::create_dir_all(&dir).unwrap();
    let message = |role: &str, text: &str| {
        serde_json::json!({"type": "message", "message": {"role": role, "content": [{"type": "text", "text": text}]}})
            .to_string()
    };
    let session = [
        serde_json::json!({"type": "session", "version": 3, "id": "01a0dd4e-6dbb-7692-ab7b-5b4e539e6778"}).to_string(),
        message("user", "[Sambl] You are Coordinator ..."),
        message("user", "Keep booking first this week"),
        message("assistant", "Booking stays first this week."),
    ]
    .join("\n");
    std::fs::write(dir.join("2026-11-22T08-00-00-000Z_x.jsonl"), session).unwrap();
    until_idle(&mut f, &first);
    turn_end(&mut f, &first);
    until_new_agent(&mut f, Some(&first));
    let brief = f.brief();
    let block = carried(&brief).unwrap_or_else(|| panic!("carried over: {brief}"));
    assert!(
        block.contains(
            "- User: Keep booking first this week\n- You: Booking stays first this week."
        ),
        "{block}"
    );
}

/// The phone Chat's message: from the user to `role:coordinator` in the
/// role's own run. It is typed into the live pane at once, and the
/// Coordinator's reply `--to user` stays in that run, where the phone's
/// feed reads it.
#[test]
fn a_phone_chat_message_to_role_coordinator_is_typed_into_the_live_pane() {
    let mut f = served("keep-phone-chat");
    f.pump();
    let agent = f.agent().expect("started");
    until_idle(&mut f, &agent);
    let role_run = role_panes::role_run_id(&f.workspace, COORDINATOR_ROLE);
    let sent = f
        .send_in(
            &role_run,
            "user",
            COORDINATOR_ROLE,
            "Ship 2.0.16 tomorrow",
            false,
            None,
        )
        .unwrap();
    for _ in 0..200 {
        if f.message(&sent).delivered_at.is_some() {
            break;
        }
        f.advance(500);
        f.pump();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let message = f.message(&sent);
    assert!(message.delivered_at.is_some(), "typed into its pane");
    assert_eq!(
        (message.run_id.0.as_str(), message.to.as_str()),
        (role_run.0.as_str(), COORDINATOR_ROLE)
    );
    assert_eq!(f.agent().as_ref(), Some(&agent), "the same conversation");

    // Its reply, sent from its pane (SAMBL_AGENT_ID, SAMBL_RUN_ID).
    let reply = f
        .send_in(
            &role_run,
            &agent.0,
            "user",
            "Noted: 2.0.16 ships tomorrow.",
            false,
            None,
        )
        .unwrap();
    let reply = f.message(&reply);
    assert_eq!(reply.from, COORDINATOR_ROLE, "it speaks as its role");
    assert_eq!((reply.run_id, reply.to.as_str()), (role_run, "user"));
}

/// At `refresh_at` (local time) the pane is refreshed once that day.
#[test]
fn a_daily_refresh_replaces_the_conversation_once_a_day() {
    let mut f = served("keep-daily");
    // 08:00 now; refreshed daily at 08:30.
    edit(
        &mut f,
        Edit {
            refresh_at: Some("08:30"),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(f.coordinator().refresh_at, "08:30");
    f.pump();
    let first = f.agent().expect("started");
    until_idle(&mut f, &first);
    tick(&mut f);
    assert_eq!(f.agent().as_ref(), Some(&first), "not before 08:30");
    f.advance(30 * MINUTE);
    let second = until_new_agent(&mut f, Some(&first));
    assert_eq!(reason(&f).as_deref(), Some(ROLE_WAKE_DAILY_REFRESH));
    f.advance(60 * MINUTE);
    for _ in 0..5 {
        tick(&mut f);
    }
    assert_eq!(f.agent().as_ref(), Some(&second), "once a day");
}

/// Starts and refreshes count against `budget_wakes`: with the day's
/// budget used up a refresh is skipped and an exit not restarted, with an
/// item, until the next day.
#[test]
fn the_wake_budget_stops_refreshes_and_restarts_until_the_next_day() {
    let mut f = served("keep-budget");
    edit(
        &mut f,
        Edit {
            refresh_turns: Some(1),
            budget_wakes: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    f.pump();
    let first = f.agent().expect("started: wake 1");
    until_idle(&mut f, &first);
    turn_end(&mut f, &first);
    let second = until_new_agent(&mut f, Some(&first));
    assert_eq!(f.coordinator().last_wake.unwrap().day_wakes, 2);
    until_idle(&mut f, &second);
    turn_end(&mut f, &second);
    for _ in 0..5 {
        tick(&mut f);
    }
    assert_eq!(f.agent().as_ref(), Some(&second), "the refresh was skipped");
    let label = item(&f).expect("an item says so").label;
    assert!(label.contains("used all 2 wakes of today"), "{label}");
    assert!(label.contains("skipped its refresh"), "{label}");

    kill(&mut f, &second);
    f.advance(10 * MINUTE);
    for _ in 0..5 {
        tick(&mut f);
    }
    assert!(f.agent().is_none(), "no restart past the budget");

    f.advance(24 * 60 * MINUTE);
    tick(&mut f);
    let third = f.agent().expect("a new day, a new budget");
    assert_ne!(third, second);
    assert_eq!(f.coordinator().last_wake.unwrap().day_wakes, 1);
    assert!(item(&f).is_none(), "the item goes once it started");
}

/// Three failed starts in a row raise `role-wake-failed` and stop the
/// retries; a message does not restart it, the user's wake does.
#[test]
fn three_failed_starts_raise_role_wake_failed_and_stop_until_the_user_wakes_it() {
    let mut f = served("keep-fail");
    f.pump();
    let mut agent = f.agent().expect("started");
    for (failure, backoff) in [(1, BACKOFF_MS[1]), (2, BACKOFF_MS[2])] {
        // Gone at once: a failed start.
        kill(&mut f, &agent);
        tick(&mut f);
        f.advance(backoff - 5_000);
        f.pump();
        assert!(f.agent().is_none(), "backoff after failure {failure}");
        tick(&mut f);
        tick(&mut f);
        agent = f.agent().expect("retried after its backoff");
        assert_eq!(reason(&f).as_deref(), Some(ROLE_WAKE_RESTARTED));
    }
    kill(&mut f, &agent);
    tick(&mut f);
    let label = item(&f).expect("role-wake-failed raised").label;
    assert!(
        label.contains("could not start 3 times in a row"),
        "{label}"
    );
    assert_eq!(
        item(&f).unwrap().kind.as_deref(),
        Some(ATTENTION_ROLE_WAKE_FAILED)
    );
    f.advance(30 * MINUTE);
    for _ in 0..3 {
        tick(&mut f);
    }
    assert!(f.agent().is_none(), "no more retries");
    f.send("user", "coordinator", "anyone there?", true)
        .unwrap();
    for _ in 0..3 {
        tick(&mut f);
    }
    assert!(f.agent().is_none(), "a message does not retry it");
    assert!(item(&f).is_some(), "the item stands");

    f.daemon
        .execute(Command::PaneWake {
            pane_id: f.pane_id(),
            fresh: false,
        })
        .unwrap();
    assert!(f.agent().is_some(), "the user's wake starts it");
    assert_eq!(reason(&f).as_deref(), Some(ROLE_WAKE_USER));
    assert!(f.brief().contains("anyone there?"), "with what waited");
    assert!(item(&f).is_none());
}

/// `role edit` checks the refresh settings.
#[test]
fn role_edit_checks_the_refresh_settings() {
    let mut f = served("keep-edit");
    for (refresh_at, refresh_turns, refresh_tokens, why) in [
        (Some("25:00"), None, None, "no local time HH:MM"),
        (Some("8"), None, None, "no local time HH:MM"),
        (None, Some(0), None, "refresh turns are 1 to 1000"),
        (
            None,
            None,
            Some(29_999),
            "refresh tokens are 30000 to 10000000",
        ),
        (None, None, Some(10_000_001), "refresh tokens are 30000 to"),
    ] {
        let error = edit(
            &mut f,
            Edit {
                refresh_at,
                refresh_turns,
                refresh_tokens,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains(why), "{error}");
    }
    let role = f.coordinator();
    assert_eq!(
        (
            role.refresh_at.as_str(),
            role.refresh_turns,
            role.refresh_tokens
        ),
        (ROLE_REFRESH_AT, ROLE_REFRESH_TURNS, ROLE_REFRESH_TOKENS)
    );
    edit(
        &mut f,
        Edit {
            refresh_at: Some("23:15"),
            refresh_turns: Some(12),
            refresh_tokens: Some(60_000),
            ..Default::default()
        },
    )
    .unwrap();
    let role = f.coordinator();
    assert_eq!(
        (
            role.refresh_at.as_str(),
            role.refresh_turns,
            role.refresh_tokens
        ),
        ("23:15", 12, 60_000)
    );
}
