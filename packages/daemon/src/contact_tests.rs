//! The user's last contact per run (`contact`): pane input, chat and brief
//! answers of the user count, everything else does not; pane input is
//! throttled; the value survives a replay; old journals read as unknown;
//! the one-time backfill.

use crate::*;
use std::sync::atomic::{AtomicU64, Ordering};

const START: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;

fn plan(id: &str, recorded: bool) -> Run {
    Run {
        id: RunId(id.into()),
        title: id.into(),
        status: RunStatus::Running,
        pipeline: Pipeline::default(),
        kind: RunKind::Plan,
        session: None,
        root: String::new(),
        archived: false,
        settings: PlanSettings::default(),
        paused: false,
        paused_at: None,
        paused_by: None,
        base_branches: Vec::new(),
        branches: Vec::new(),
        workspace_repos: None,
        parent: None,
        waits: Vec::new(),
        notes: String::new(),
        slider_suggestions: Vec::new(),
        forked_from: None,
        ownership: Default::default(),
        last_user_contact: None,
        contact_recorded: recorded,
        kept: false,
    }
}

/// A daemon on a clock the test moves, with plan `run-1`.
fn daemon() -> (Daemon, Arc<AtomicU64>) {
    let mut daemon = Daemon::in_memory().unwrap();
    let clock = Arc::new(AtomicU64::new(START));
    daemon.set_clock({
        let clock = Arc::clone(&clock);
        Arc::new(move || clock.load(Ordering::SeqCst))
    });
    daemon
        .journal
        .append(&Event::RunCreated {
            run: plan("run-1", true),
        })
        .unwrap();
    (daemon, clock)
}

fn run_id() -> RunId {
    RunId("run-1".into())
}

/// What the snapshot says (journaled contact plus what is not yet).
fn shown(daemon: &Daemon, run: &str) -> Option<UserContact> {
    daemon
        .snapshot()
        .unwrap()
        .runs
        .into_iter()
        .find(|r| r.id.0 == run)
        .unwrap()
        .last_user_contact
}

/// What the journal's projection says.
fn journaled(daemon: &Daemon, run: &str) -> Option<UserContact> {
    daemon
        .journal
        .run(&RunId(run.into()))
        .unwrap()
        .unwrap()
        .last_user_contact
}

fn contact_events(daemon: &Daemon) -> u64 {
    daemon.journal.count_events("run-user-contact").unwrap()
}

fn contact(at: u64, kind: UserContactKind) -> Option<UserContact> {
    Some(UserContact {
        at: at.to_string(),
        kind,
        backfilled: false,
    })
}

fn message(from: &str, to: &str) -> Command {
    message_in("run-1", from, to)
}

fn message_in(run: &str, from: &str, to: &str) -> Command {
    Command::MessageSend {
        run_id: RunId(run.into()),
        from: from.into(),
        to: to.into(),
        message_type: "message".into(),
        subject: String::new(),
        body: "how is it going?".into(),
        stage_id: None,
        attempt_id: None,
        urgent: false,
        forward_of: None,
    }
}

fn brief(daemon: &mut Daemon, from: &str, title: &str) -> String {
    daemon
        .execute(Command::BriefCreate {
            run_id: run_id(),
            from: from.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Blocking,
            title: title.into(),
            blocks: Vec::new(),
            answer_spec: Some(BriefAnswerKind::Text),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            brief_kind: None,
            permission: None,
        })
        .unwrap();
    daemon
        .journal
        .briefs()
        .unwrap()
        .into_iter()
        .find(|brief| brief.title == title)
        .unwrap()
        .id
}

fn answer(by: Option<BriefResponder>, by_id: Option<&str>, brief_id: &str) -> Command {
    Command::BriefAnswer {
        brief_id: brief_id.into(),
        answer: BriefAnswer {
            text: Some("go ahead".into()),
            ..Default::default()
        },
        by,
        by_id: by_id.map(str::to_string),
    }
}

/// An agent in `pane` of `run`, journaled only (no process).
fn agent_in(daemon: &mut Daemon, agent: &str, run: &str, pane: &str) -> AgentId {
    daemon
        .journal
        .append(&Event::AgentSpawned {
            agent: Agent {
                id: AgentId(agent.into()),
                profile: "probe".into(),
                run_id: RunId(run.into()),
                pane_id: PaneId(pane.into()),
            },
            pane: Pane {
                id: PaneId(pane.into()),
                run_id: RunId(run.into()),
                title: "orchestrator".into(),
                restart: None,
                sleeping: None,
                trust_accepted: None,
                usage_limit: None,
                account_move: None,
            },
        })
        .unwrap();
    AgentId(agent.into())
}

#[test]
fn a_user_chat_message_is_recorded_and_others_are_not() {
    let (mut daemon, clock) = daemon();
    assert_eq!(shown(&daemon, "run-1"), None);
    // An agent's message, and one "from user" the daemon sends itself
    // outside a request of the user's, do not count.
    daemon
        .execute_as_user(message("agent-9", "orchestrator"))
        .unwrap();
    daemon.execute(message("user", "orchestrator")).unwrap();
    assert_eq!(contact_events(&daemon), 0);
    assert_eq!(shown(&daemon, "run-1"), None);

    clock.store(START + MINUTE, Ordering::SeqCst);
    daemon
        .execute_as_user(message("user", "orchestrator"))
        .unwrap();
    let expected = contact(START + MINUTE, UserContactKind::Chat);
    assert_eq!(journaled(&daemon, "run-1"), expected);
    assert_eq!(shown(&daemon, "run-1"), expected);
    assert_eq!(contact_events(&daemon), 1);
}

#[test]
fn only_the_users_brief_answers_are_recorded() {
    let (mut daemon, clock) = daemon();
    // An orchestrator's answer, a timeout's default and a dismissal's
    // default do not count, nor an answer outside a user's request.
    let by_agent = brief(&mut daemon, "agent-7", "Orchestrator answers");
    daemon
        .execute_as_user(answer(None, Some("agent-3"), &by_agent))
        .unwrap();
    let timeout = brief(&mut daemon, "agent-7", "Times out");
    daemon
        .execute_as_user(answer(Some(BriefResponder::Timeout), None, &timeout))
        .unwrap();
    let dismissed = brief(&mut daemon, "agent-7", "Dismissed default");
    daemon
        .execute_as_user(answer(
            Some(BriefResponder::DismissedDefault),
            None,
            &dismissed,
        ))
        .unwrap();
    let inline = brief(&mut daemon, "agent-7", "Answered by a follow-up");
    daemon.execute(answer(None, None, &inline)).unwrap();
    for id in [&by_agent, &timeout, &dismissed, &inline] {
        assert!(
            daemon.journal.brief(id).unwrap().unwrap().answer.is_some(),
            "{id} not answered"
        );
    }
    assert_eq!(contact_events(&daemon), 0);
    assert_eq!(shown(&daemon, "run-1"), None);

    // The user (desktop or shell) and a paired phone count.
    clock.store(START + MINUTE, Ordering::SeqCst);
    let user = brief(&mut daemon, "agent-7", "User answers");
    daemon.execute_as_user(answer(None, None, &user)).unwrap();
    assert_eq!(
        journaled(&daemon, "run-1"),
        contact(START + MINUTE, UserContactKind::BriefAnswer)
    );
    clock.store(START + 2 * MINUTE, Ordering::SeqCst);
    let phone = brief(&mut daemon, "agent-7", "Phone answers");
    daemon
        .execute_as_user(answer(Some(BriefResponder::Device), Some("dev-1"), &phone))
        .unwrap();
    assert_eq!(
        journaled(&daemon, "run-1"),
        contact(START + 2 * MINUTE, UserContactKind::BriefAnswer)
    );
    assert_eq!(contact_events(&daemon), 2);
}

#[test]
fn pane_input_is_shown_at_once_but_journaled_once_per_pane_per_window() {
    let (mut daemon, clock) = daemon();
    let orchestrator = agent_in(&mut daemon, "agent-1", "run-1", "pane-1");
    let worker = agent_in(&mut daemon, "agent-2", "run-1", "pane-2");
    // Not a request of the user's: nothing.
    assert!(daemon
        .note_user_pane_input(&orchestrator)
        .unwrap()
        .is_empty());
    assert_eq!(shown(&daemon, "run-1"), None);

    daemon.set_user_request(true);
    assert_eq!(daemon.note_user_pane_input(&orchestrator).unwrap().len(), 1);
    let first = contact(START, UserContactKind::PaneInput);
    assert_eq!(journaled(&daemon, "run-1"), first);

    // Within the window: shown at once, not journaled.
    clock.store(START + MINUTE, Ordering::SeqCst);
    assert!(daemon
        .note_user_pane_input(&orchestrator)
        .unwrap()
        .is_empty());
    clock.store(START + 2 * MINUTE, Ordering::SeqCst);
    assert!(daemon
        .note_user_pane_input(&orchestrator)
        .unwrap()
        .is_empty());
    let latest = contact(START + 2 * MINUTE, UserContactKind::PaneInput);
    assert_eq!(shown(&daemon, "run-1"), latest);
    assert_eq!(journaled(&daemon, "run-1"), first);
    assert_eq!(contact_events(&daemon), 1);
    // Another pane of the plan has a window of its own.
    assert_eq!(daemon.note_user_pane_input(&worker).unwrap().len(), 1);
    assert_eq!(contact_events(&daemon), 2);

    // The flush journals what the window held back once it has passed.
    assert!(daemon.flush_pane_contacts().unwrap().is_empty());
    clock.store(START + PANE_WINDOW, Ordering::SeqCst);
    assert_eq!(daemon.flush_pane_contacts().unwrap().len(), 1);
    assert_eq!(journaled(&daemon, "run-1"), latest);
    assert!(daemon.flush_pane_contacts().unwrap().is_empty());
    // A new window after the flush.
    clock.store(START + PANE_WINDOW + MINUTE, Ordering::SeqCst);
    assert!(daemon
        .note_user_pane_input(&orchestrator)
        .unwrap()
        .is_empty());
    clock.store(START + 2 * PANE_WINDOW + MINUTE, Ordering::SeqCst);
    assert_eq!(daemon.note_user_pane_input(&orchestrator).unwrap().len(), 1);
    assert_eq!(
        journaled(&daemon, "run-1"),
        contact(START + 2 * PANE_WINDOW + MINUTE, UserContactKind::PaneInput)
    );
    // Quiet panes are forgotten.
    clock.store(START + 4 * PANE_WINDOW, Ordering::SeqCst);
    daemon.flush_pane_contacts().unwrap();
    assert!(daemon.contact_panes_noted() == 0);
    daemon.set_user_request(false);
}

const PANE_WINDOW: u64 = crate::contact::PANE_INPUT_JOURNAL_MS;

#[test]
fn a_subplans_contact_is_its_own() {
    let (mut daemon, _clock) = daemon();
    let mut child = plan("run-2", true);
    child.parent = Some(run_id());
    daemon
        .journal
        .append(&Event::RunCreated { run: child })
        .unwrap();
    let worker = agent_in(&mut daemon, "agent-5", "run-2", "pane-5");
    daemon.set_user_request(true);
    daemon.note_user_pane_input(&worker).unwrap();
    daemon.set_user_request(false);
    assert_eq!(
        journaled(&daemon, "run-2"),
        contact(START, UserContactKind::PaneInput)
    );
    assert_eq!(journaled(&daemon, "run-1"), None);
}

/// Typing into a live pane over `SessionSend`: the user's text and Enter
/// count; terminal reports (focus) and the daemon's own typing do not.
#[cfg(windows)]
#[test]
fn typing_into_a_live_pane_is_pane_input() {
    let (mut daemon, clock) = daemon();
    daemon
        .execute(Command::AgentSpawn {
            run_id: run_id(),
            pane_id: PaneId("pane-1".into()),
            profile: AgentProfile {
                name: "probe".into(),
                binary: "cmd".into(),
                args: vec!["/k".into()],
                profile: String::new(),
                native_session: None,
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                claude_account: None,
                claude_fork_from: None,
            },
        })
        .unwrap();
    let agent = daemon.journal.agents().unwrap().pop().unwrap().id;
    let send = |text: &str| Command::SessionSend {
        agent_id: agent.clone(),
        text: text.into(),
        trace_id: "t".into(),
        raw: true,
    };
    daemon.execute_as_user(send("\x1b[I")).unwrap();
    daemon.execute(send("echo daemon\r")).unwrap();
    assert_eq!(contact_events(&daemon), 0);
    clock.store(START + MINUTE, Ordering::SeqCst);
    daemon.execute_as_user(send("echo hi\r")).unwrap();
    assert_eq!(
        journaled(&daemon, "run-1"),
        contact(START + MINUTE, UserContactKind::PaneInput)
    );
    daemon
        .execute(Command::AgentKill { agent_id: agent })
        .unwrap();
}

#[test]
fn contact_survives_a_replay_and_old_journals_read_as_unknown() {
    let mut journal = sambl_journal::Journal::open_in_memory().unwrap();
    // A run as an older daemon journaled it: no contact fields at all.
    let old: Event = serde_json::from_str(
        r#"{"kind":"run-created","run":{"id":"run-old","title":"old","status":"running","pipeline":{"stages":[]}}}"#,
    )
    .unwrap();
    journal.append(&old).unwrap();
    journal
        .append(&Event::RunCreated {
            run: plan("run-1", true),
        })
        .unwrap();
    let event = |at: u64, kind| Event::RunUserContact {
        run_id: run_id(),
        at: at.to_string(),
        contact_kind: kind,
        backfilled: false,
    };
    journal
        .append(&event(START + 2 * MINUTE, UserContactKind::Chat))
        .unwrap();
    // An older contact journaled later (a flushed pane input) keeps the newest.
    journal
        .append(&event(START + MINUTE, UserContactKind::PaneInput))
        .unwrap();
    journal.rebuild_projections().unwrap();
    let daemon = Daemon::over_journal(journal).unwrap();
    assert_eq!(
        shown(&daemon, "run-1"),
        contact(START + 2 * MINUTE, UserContactKind::Chat)
    );
    let old = daemon
        .snapshot()
        .unwrap()
        .runs
        .into_iter()
        .find(|run| run.id.0 == "run-old")
        .unwrap();
    assert_eq!(old.last_user_contact, None);
    assert!(!old.contact_recorded, "an old run reads as unknown");
}

/// A journal from before contact was recorded: old plans with user chat
/// and brief answers, daemon-sent "user" messages and others' answers.
fn old_journal(daemon: &mut Daemon) {
    let journal = &mut daemon.journal;
    for id in ["run-a", "run-b", "run-c"] {
        journal
            .append(&Event::RunCreated {
                run: plan(id, false),
            })
            .unwrap();
    }
    let msg = |id: &str, run: &str, from: &str, kind: &str, at: u64| Event::MessageCreated {
        message: OrchestrationMessage {
            id: id.into(),
            run_id: RunId(run.into()),
            from: from.into(),
            to: "orchestrator".into(),
            message_type: kind.into(),
            subject: String::new(),
            body: "hello".into(),
            stage_id: None,
            attempt_id: None,
            created_at: at.to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        },
    };
    let brief = |id: &str, run: &str| Event::BriefCreated {
        brief: Box::new(Brief {
            id: id.into(),
            run_id: Some(RunId(run.into())),
            title: id.into(),
            ..Default::default()
        }),
    };
    let answered = |id: &str, by: BriefResponder, at: u64| Event::BriefAnswered {
        brief_id: id.into(),
        answer: BriefAnswer::default(),
        by,
        by_id: None,
        at: at.to_string(),
    };
    for event in [
        // run-a: chat, then a newer user brief answer, then an older one.
        msg("m-1", "run-a", "user", "message", START - 10 * MINUTE),
        brief("b-1", "run-a"),
        answered("b-1", BriefResponder::User, START - 5 * MINUTE),
        brief("b-2", "run-a"),
        answered("b-2", BriefResponder::Device, START - 20 * MINUTE),
        // run-b: only what does not count, and a newer agent message.
        msg("m-2", "run-b", "user", "brief-answer", START - MINUTE),
        msg("m-3", "run-b", "user", "user_request", START - MINUTE),
        msg("m-4", "run-b", "agent-1", "message", START - MINUTE),
        brief("b-3", "run-b"),
        answered("b-3", BriefResponder::Orchestrator, START - MINUTE),
        brief("b-4", "run-b"),
        answered("b-4", BriefResponder::Timeout, START - MINUTE),
        // run-c: a chat newer than its brief answer.
        brief("b-5", "run-c"),
        answered("b-5", BriefResponder::User, START - 30 * MINUTE),
        msg("m-5", "run-c", "user", "message", START - 3 * MINUTE),
        // run-1 (recorded from its start) has a "user" message the live
        // recording did not take: never backfilled.
        msg("m-6", "run-1", "user", "message", START - MINUTE),
    ] {
        journal.append(&event).unwrap();
    }
}

#[test]
fn the_backfill_takes_the_newest_user_answer_or_chat_once() {
    let (mut daemon, _clock) = daemon();
    old_journal(&mut daemon);
    let backfilled = |at: u64, kind| {
        Some(UserContact {
            at: at.to_string(),
            kind,
            backfilled: true,
        })
    };
    assert_eq!(daemon.backfill_user_contacts().unwrap().len(), 2);
    assert_eq!(
        journaled(&daemon, "run-a"),
        backfilled(START - 5 * MINUTE, UserContactKind::BriefAnswer)
    );
    assert_eq!(journaled(&daemon, "run-b"), None);
    assert_eq!(
        journaled(&daemon, "run-c"),
        backfilled(START - 3 * MINUTE, UserContactKind::Chat)
    );
    assert_eq!(journaled(&daemon, "run-1"), None);
    assert!(daemon
        .journal
        .meta(crate::contact::BACKFILL_DONE)
        .unwrap()
        .is_some());

    // Once per journal: never again, not even in a later daemon, and the
    // apply step alone does nothing either.
    assert!(daemon.backfill_user_contacts().unwrap().is_empty());
    daemon.contact_backfill_untaken();
    assert!(daemon.take_contact_backfill().is_none());
    assert!(daemon.apply_contact_backfill(None).unwrap().is_empty());
    assert_eq!(contact_events(&daemon), 2);
    // Replayed, it says the same.
    daemon.journal.rebuild_projections().unwrap();
    assert_eq!(
        journaled(&daemon, "run-a"),
        backfilled(START - 5 * MINUTE, UserContactKind::BriefAnswer)
    );
}

#[test]
fn the_backfill_never_overrides_a_recorded_contact() {
    let (mut daemon, clock) = daemon();
    old_journal(&mut daemon);
    // run-c was talked to after the daemon started, before the backfill.
    clock.store(START + MINUTE, Ordering::SeqCst);
    daemon
        .execute_as_user(message_in("run-c", "user", "orchestrator"))
        .unwrap();
    daemon.backfill_user_contacts().unwrap();
    assert_eq!(
        journaled(&daemon, "run-c"),
        contact(START + MINUTE, UserContactKind::Chat)
    );
}

/// A journal with nothing to backfill gets no event at all: clients'
/// streams see nothing, and the backfill still never runs again.
#[test]
fn a_backfill_with_nothing_to_take_journals_nothing() {
    let (mut daemon, _clock) = daemon();
    let before = daemon.journal.latest_seq().unwrap();
    assert!(daemon.backfill_user_contacts().unwrap().is_empty());
    assert_eq!(daemon.journal.latest_seq().unwrap(), before);
    daemon.contact_backfill_untaken();
    assert!(daemon.take_contact_backfill().is_none());
}
