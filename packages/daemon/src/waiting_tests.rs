//! Agents waiting for a reply (`waiting`): turn ends reported the way the
//! Claude Code hooks report them (`AgentWaiting`), in panes of the fake
//! `claude` from `sambl-test-fakes`. Never a real agent.

use crate::trust_tests::Fixture;
use crate::*;

fn waiting_items(f: &Fixture) -> Vec<AttentionItem> {
    f.daemon
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_WAITING))
        .collect()
}

/// A plan whose fake Claude starts at its prompt (no trust prompt).
fn plan(f: &mut Fixture, tag: &str) -> RunId {
    let (run, root) = f.plan(tag, "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    run
}

fn turn_end(f: &mut Fixture, run: &RunId, agent: &AgentId, message: &str) {
    f.daemon
        .execute(Command::AgentWaiting {
            run_id: run.clone(),
            agent_id: agent.clone(),
            attempt_id: None,
            event: "stop".into(),
            message: message.into(),
            context_tokens: None,
            limit: None,
            error: None,
        })
        .unwrap();
}

/// `agent` asks the user a brief (`sambl brief ask`).
fn ask(f: &mut Fixture, run: &RunId, agent: &AgentId, title: &str) {
    f.daemon
        .execute(Command::BriefCreate {
            run_id: run.clone(),
            from: agent.0.clone(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Blocking,
            title: title.into(),
            blocks: Vec::new(),
            answer_spec: None,
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            brief_kind: None,
            permission: None,
        })
        .unwrap();
}

fn send(f: &mut Fixture, agent: &AgentId, text: &str) {
    f.daemon
        .execute(Command::SessionSend {
            agent_id: agent.clone(),
            text: text.into(),
            raw: true,
            trace_id: String::new(),
        })
        .unwrap();
}

#[test]
fn a_turn_end_waits_until_typed_input_but_not_terminal_chatter() {
    let mut f = Fixture::new("waiting-typed");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    turn_end(
        &mut f,
        &run,
        &agent,
        "I read the spec.\n\nShould I split the stage in two?",
    );
    let items = waiting_items(&f);
    assert_eq!(items.len(), 1, "{items:?}");
    let item = &items[0];
    assert_eq!(item.id, waiting_attention_id(&agent));
    assert_eq!(item.waiting, Some(WaitingTone::Question));
    assert_eq!(
        item.label,
        "I read the spec.\n\nShould I split the stage in two?"
    );
    assert_eq!(item.run_id.as_ref(), Some(&run));
    assert_eq!(item.agent_id.as_ref(), Some(&agent));
    assert_eq!(item.pane_id, Some(PaneId("pane-orch".into())));
    // The idle notice repeats it: still one item.
    f.daemon
        .execute(Command::AgentWaiting {
            run_id: run.clone(),
            agent_id: agent.clone(),
            attempt_id: None,
            event: "idle".into(),
            message: "Should I split the stage in two?".into(),
            context_tokens: None,
            limit: None,
            error: None,
        })
        .unwrap();
    assert_eq!(waiting_items(&f).len(), 1);
    // Focus reports and arrow keys are the terminal's, not a reply.
    for chatter in ["\x1b[I", "\x1b[O", "\x1b[A", "\r"] {
        send(&mut f, &agent, chatter);
        f.pump_for(100);
        assert_eq!(waiting_items(&f).len(), 1, "{chatter:?} must not clear it");
    }
    send(&mut f, &agent, "y");
    assert!(waiting_items(&f).is_empty());

    // A plain reply is Replied.
    turn_end(&mut f, &run, &agent, "Split it. Both halves are queued.");
    assert_eq!(waiting_items(&f)[0].waiting, Some(WaitingTone::Replied));
}

#[test]
fn a_message_starting_a_new_turn_and_sleep_clear_it() {
    let mut f = Fixture::new("waiting-turn");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    turn_end(&mut f, &run, &agent, "Done.");
    assert_eq!(waiting_items(&f).len(), 1);
    f.daemon
        .execute(Command::MessageSend {
            run_id: run.clone(),
            from: "daemon".into(),
            to: agent.0.clone(),
            message_type: "message".into(),
            subject: "Next".into(),
            body: "Carry on.".into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        })
        .unwrap();
    f.pump_until("the item to clear on the new turn", |f| {
        waiting_items(f).is_empty()
    });

    turn_end(&mut f, &run, &agent, "Carried on.");
    assert_eq!(waiting_items(&f).len(), 1);
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    f.pump_until("the item to clear once the pane sleeps", |f| {
        waiting_items(f).is_empty()
    });
}

#[test]
fn workers_wait_only_with_a_question_until_their_attempt_ends() {
    let mut f = Fixture::new("waiting-worker");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-attempt-w");
    f.daemon
        .journal
        .append(&Event::AttemptCreated {
            attempt: StageAttempt {
                briefed_knowledge: Vec::new(),
                start_commits: Vec::new(),
                cloud: None,
                handover: None,
                brief_sections: None,
                id: "attempt-w".into(),
                run_id: run.clone(),
                stage_id: StageId("stage-w".into()),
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
    f.pump_for(200);
    turn_end(&mut f, &run, &agent, "Implemented the parser; tests pass.");
    assert!(waiting_items(&f).is_empty(), "left to stall detection");
    turn_end(
        &mut f,
        &run,
        &agent,
        "Which format should dates use, ISO or RFC 2822?",
    );
    let items = waiting_items(&f);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].attempt_id.as_deref(), Some("attempt-w"));
    assert_eq!(items[0].stage_id, Some(StageId("stage-w".into())));
    f.daemon
        .journal
        .append(&Event::AttemptFinished {
            attempt_id: "attempt-w".into(),
            status: AttemptStatus::Succeeded,
            finished_at: "1".into(),
            exit_reason: None,
        })
        .unwrap();
    f.pump_until("the item to clear once the attempt ended", |f| {
        waiting_items(f).is_empty()
    });
    // A finished worker's pane raises nothing.
    turn_end(&mut f, &run, &agent, "Anything else?");
    assert!(waiting_items(&f).is_empty());
}

#[test]
fn nothing_is_raised_while_a_claude_dialog_is_open() {
    let mut f = Fixture::new("waiting-dialog");
    let run = plan(&mut f, "repo");
    let root = f.dir.join("repo");
    std::fs::write(root.join("sambl-fake-dialog.txt"), "").unwrap();
    let (agent, _tee) = f.spawn(&run, "pane-dialog");
    f.pump_until("the dialog item", |f| {
        f.daemon
            .attention()
            .unwrap()
            .iter()
            .any(|item| item.kind.as_deref() == Some(ATTENTION_CLAUDE_DIALOG))
    });
    turn_end(&mut f, &run, &agent, "Should I go on?");
    assert!(waiting_items(&f).is_empty());
}

#[test]
fn the_label_is_the_agents_tldr() {
    let mut f = Fixture::new("waiting-tldr");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    turn_end(
        &mut f,
        &run,
        &agent,
        "I went through all 14 call sites of the flag.\n\n```\nTL;DR: not this one\n```\n\n**TL;DR:** Renamed the flag everywhere and the tests pass.\nShall I open a PR?",
    );
    let items = waiting_items(&f);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(
        items[0].label,
        "Renamed the flag everywhere and the tests pass. Shall I open a PR?"
    );
    assert_eq!(items[0].waiting, Some(WaitingTone::Question));
}

#[test]
fn an_open_brief_of_the_turn_stands_for_its_waiting_item() {
    let mut f = Fixture::new("waiting-brief");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    // Brief timestamps are milliseconds: keep the turn's events apart.
    let tick = || std::thread::sleep(std::time::Duration::from_millis(5));
    tick();
    ask(&mut f, &run, &agent, "Which database should the cache use?");
    tick();
    turn_end(
        &mut f,
        &run,
        &agent,
        "TL;DR: I asked which database the cache should use; see the brief.",
    );
    assert!(waiting_items(&f).is_empty(), "the brief says it already");
    // The idle notice repeats the same turn end.
    f.daemon
        .execute(Command::AgentWaiting {
            run_id: run.clone(),
            agent_id: agent.clone(),
            attempt_id: None,
            event: "idle".into(),
            message: "TL;DR: I asked which database the cache should use.".into(),
            context_tokens: None,
            limit: None,
            error: None,
        })
        .unwrap();
    assert!(waiting_items(&f).is_empty());
    // The user typed a reply instead: the next turn end shows, though the
    // brief is still open. The agent is asked to check its open brief
    // first (`chat_answers`); the item shows once that turn ends.
    send(&mut f, &agent, "Use Postgres.\r");
    f.pump_for(100);
    tick();
    turn_end(&mut f, &run, &agent, "TL;DR: The cache uses Postgres now.");
    assert!(
        waiting_items(&f).is_empty(),
        "the open-briefs notice goes first"
    );
    turn_end(&mut f, &run, &agent, "TL;DR: The brief stays open.");
    let items = waiting_items(&f);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].label, "The cache uses Postgres now.");
    assert_eq!(
        f.daemon
            .journal
            .open_briefs()
            .unwrap()
            .iter()
            .filter(|brief| brief.from == agent.0)
            .count(),
        1
    );
}

/// What the window shows for `pane` (`activity`): its state word.
fn activity(f: &Fixture, pane: &str) -> Option<String> {
    f.daemon.activity_frame().1["panes"][pane]["state"]
        .as_str()
        .map(str::to_string)
}

/// The daemon tells the window whether an agent works or waits, from its
/// turns, not from output the window happened to receive: working when
/// first seen, on its prompt hook, a typed reply or a message; waiting from
/// its turn end; gone once the pane sleeps.
#[test]
fn the_window_is_told_whether_an_agent_works_or_waits() {
    let mut f = Fixture::new("waiting-activity");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    assert_eq!(activity(&f, "pane-orch").as_deref(), Some("working"));

    turn_end(&mut f, &run, &agent, "Done.");
    assert_eq!(activity(&f, "pane-orch").as_deref(), Some("waiting"));
    let (version, _) = f.daemon.activity_frame();
    // Chatter and a repeated turn end change nothing.
    send(&mut f, &agent, "\x1b[I");
    turn_end(&mut f, &run, &agent, "Done.");
    assert_eq!(f.daemon.activity_frame().0, version);

    send(&mut f, &agent, "y");
    assert_eq!(activity(&f, "pane-orch").as_deref(), Some("working"));
    turn_end(&mut f, &run, &agent, "Did it.");
    assert_eq!(activity(&f, "pane-orch").as_deref(), Some("waiting"));

    // Claude Code's prompt hook: a new turn.
    let response = f.daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: Command::AgentDigest {
            run_id: run.clone(),
            agent_id: agent.clone(),
        },
        trace_id: None,
        request_id: None,
    });
    assert!(response.error.is_none(), "{:?}", response.error);
    assert_eq!(activity(&f, "pane-orch").as_deref(), Some("working"));
    let since = f.daemon.activity_frame().1["panes"]["pane-orch"]["since"].as_u64();
    assert!(since.is_some_and(|ms| ms > 0));

    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-orch".into()),
        })
        .unwrap();
    f.pump_until("a sleeping pane to drop out", |f| {
        activity(f, "pane-orch").is_none()
    });
}
