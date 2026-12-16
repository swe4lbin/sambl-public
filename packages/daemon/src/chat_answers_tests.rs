//! Briefs answered in chat (`chat_answers`): a reply typed into an agent's
//! pane while it has open briefs gets it one notice at its next turn end.
//! Turn ends are reported the way the Claude Code hooks report them
//! (`AgentWaiting`), in panes of the fake `claude` from `sambl-test-fakes`.
//! Never a real agent.

use crate::chat_answers::CHAT_ANSWERS_MESSAGE;
use crate::trust_tests::{typed, Fixture};
use crate::*;

/// A plan whose fake Claude starts at its prompt, with a live agent pane.
fn agent(f: &mut Fixture, tag: &str) -> (RunId, AgentId, crate::trust_tests::Tee) {
    let (run, root) = f.plan(tag, "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    let (agent, tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    (run, agent, tee)
}

fn ask(f: &mut Fixture, run: &RunId, from: &str, title: &str) -> String {
    f.daemon
        .execute(Command::BriefCreate {
            run_id: run.clone(),
            from: from.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Soon,
            title: title.into(),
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
            needs_desk: false,
            brief_kind: None,
            permission: None,
        })
        .unwrap();
    f.daemon.journal.briefs().unwrap().pop().unwrap().id
}

/// The user types `text` and Enter into the pane, as the terminal does.
fn reply(f: &mut Fixture, agent: &AgentId, text: &str) {
    for keys in [text, "\r"] {
        f.daemon
            .execute(Command::SessionSend {
                agent_id: agent.clone(),
                text: keys.into(),
                raw: true,
                trace_id: String::new(),
            })
            .unwrap();
    }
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

fn notices(f: &Fixture) -> Vec<OrchestrationMessage> {
    f.daemon
        .journal
        .messages()
        .unwrap()
        .into_iter()
        .filter(|message| message.message_type == CHAT_ANSWERS_MESSAGE)
        .collect()
}

fn waiting_labels(f: &Fixture) -> Vec<String> {
    f.daemon
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_WAITING))
        .map(|item| item.label)
        .collect()
}

#[test]
fn a_reply_while_a_brief_is_open_gets_one_notice_at_the_turn_end() {
    let mut f = Fixture::new("chat-answers-notice");
    let (run, agent, tee) = agent(&mut f, "repo");
    let id = ask(&mut f, &run, &agent.0, "Which cache?");
    // The brief stands for the turn's waiting item.
    turn_end(&mut f, &run, &agent, "TL;DR: Asked which cache to use.");
    assert!(waiting_labels(&f).is_empty());
    reply(&mut f, &agent, "use redis");
    f.pump_for(200);
    assert!(notices(&f).is_empty(), "never mid-turn");

    turn_end(
        &mut f,
        &run,
        &agent,
        "Switched.\nTL;DR: Switched the cache to redis.",
    );
    let sent = notices(&f);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let notice = &sent[0];
    assert_eq!(notice.to, agent.0);
    assert_eq!(notice.from, "daemon");
    assert!(
        notice.body.contains(&format!("- {id}: Which cache?"))
            && notice
                .body
                .contains("sambl brief withdraw <id> --reason 'Answered in chat: <the answer>'")
            && notice
                .body
                .contains("Leave it open if the message did not answer it."),
        "{}",
        notice.body
    );
    // The notice holds the turn end's waiting item back.
    assert!(waiting_labels(&f).is_empty());
    f.pump_until("the notice typed into the pane", |_| {
        String::from_utf8_lossy(&typed(&tee)).contains(&format!("- {id}: Which cache?"))
    });

    // The turn the notice started ends as the user's turn did: its item,
    // no second notice although the brief is still open.
    turn_end(
        &mut f,
        &run,
        &agent,
        "TL;DR: Left brief open, not answered.",
    );
    assert_eq!(notices(&f).len(), 1);
    assert_eq!(waiting_labels(&f), ["Switched the cache to redis."]);
    assert!(f.daemon.journal.brief(&id).unwrap().unwrap().is_open());
    // Nor is the notice's turn a chat line: only the user's turns are.
    let replies: Vec<String> = f
        .daemon
        .journal
        .messages_of_run(&run)
        .unwrap()
        .into_iter()
        .filter(|message| message.message_type == AGENT_REPLY_MESSAGE)
        .map(|message| message.body)
        .collect();
    assert_eq!(
        replies,
        [
            "TL;DR: Asked which cache to use.",
            "Switched.
TL;DR: Switched the cache to redis."
        ]
    );

    // Another turn end without a new reply: nothing more.
    turn_end(&mut f, &run, &agent, "TL;DR: Still here.");
    assert_eq!(notices(&f).len(), 1);
    assert_eq!(waiting_labels(&f), ["Still here."]);

    // A new reply is a new chance: one more notice.
    reply(&mut f, &agent, "and the TTL?");
    turn_end(&mut f, &run, &agent, "TL;DR: TTL is 60 s.");
    assert_eq!(notices(&f).len(), 2);
    f.daemon
        .execute(Command::AgentKill { agent_id: agent })
        .unwrap();
}

#[test]
fn no_notice_for_a_brief_closed_before_the_turn_end_or_for_the_daemons_own() {
    let mut f = Fixture::new("chat-answers-closed");
    let (run, agent, _tee) = agent(&mut f, "repo");
    let id = ask(&mut f, &run, &agent.0, "Which cache?");
    ask(&mut f, &run, BRIEF_FROM_DAEMON, "Land the plan?");
    turn_end(&mut f, &run, &agent, "TL;DR: Asked which cache to use.");
    reply(&mut f, &agent, "use redis");
    f.daemon
        .execute(Command::BriefWithdraw {
            brief_id: id,
            reason: Some("Answered in chat: redis".into()),
        })
        .unwrap();
    turn_end(&mut f, &run, &agent, "TL;DR: Switched the cache to redis.");
    assert!(notices(&f).is_empty());
    // The turn end shows as usual.
    assert_eq!(waiting_labels(&f), ["Switched the cache to redis."]);

    // Answered through Sambl meanwhile: no notice either.
    let id = ask(&mut f, &run, &agent.0, "Which TTL?");
    reply(&mut f, &agent, "60 s");
    f.daemon
        .execute(Command::BriefAnswer {
            brief_id: id,
            answer: BriefAnswer {
                choice: Some("memory".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    turn_end(&mut f, &run, &agent, "TL;DR: Done.");
    assert!(notices(&f).is_empty());
    f.daemon
        .execute(Command::AgentKill { agent_id: agent })
        .unwrap();
}

#[test]
fn a_brief_answer_typed_in_by_the_daemon_brings_no_notice() {
    let mut f = Fixture::new("chat-answers-daemon-input");
    let (run, agent, tee) = agent(&mut f, "repo");
    let answered = ask(&mut f, &run, &agent.0, "Which cache?");
    let open = ask(&mut f, &run, &agent.0, "Which TTL?");
    turn_end(
        &mut f,
        &run,
        &agent,
        "TL;DR: Asked about the cache and its TTL.",
    );
    f.daemon
        .execute(Command::BriefAnswer {
            brief_id: answered,
            answer: BriefAnswer {
                choice: Some("redis".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    f.pump_until("the answer typed into the session", |_| {
        String::from_utf8_lossy(&typed(&tee)).contains("Answer to your brief Which cache?")
    });
    turn_end(&mut f, &run, &agent, "TL;DR: Using redis.");
    assert!(notices(&f).is_empty(), "only the user's typing counts");
    assert!(f.daemon.journal.brief(&open).unwrap().unwrap().is_open());
    assert_eq!(waiting_labels(&f), ["Using redis."]);
    f.daemon
        .execute(Command::AgentKill { agent_id: agent })
        .unwrap();
}

/// The live test's loss (stage "Daemon messages marked delivered but
/// lost"): the notice comes at the Stop hook, while Claude Code still ends
/// its turn and drops the keys typed meanwhile (the fake's
/// `sambl-fake-turn-end.txt`), and the user answers the brief through
/// Sambl a second later. Both reach the agent, in order, as two submits,
/// and each is marked delivered only once its submit showed.
#[test]
fn a_notice_at_the_turn_end_and_an_answer_right_after_both_arrive_in_order() {
    let mut f = Fixture::new("chat-answers-turn-end");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-turn-end.txt"), "1500").unwrap();
    let (agent, _tee) = f.spawn(&run, "pane-orch");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    let id = ask(&mut f, &run, &agent.0, "Which cache?");
    turn_end(&mut f, &run, &agent, "TL;DR: Asked which cache to use.");
    // The user's reply; the fake then ends its turn as Claude Code does.
    reply(&mut f, &agent, "end turn");
    f.pump_until("the turn ending", |f| {
        f.screen(&agent).contains("esc to interrupt")
    });
    turn_end(&mut f, &run, &agent, "TL;DR: Not landed yet.");
    let sent = notices(&f);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let notice = sent[0].id.clone();
    f.pump_for(1_000);
    f.daemon
        .execute(Command::BriefAnswer {
            brief_id: id.clone(),
            answer: BriefAnswer {
                choice: Some("redis".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    let answer = "got: Answer to your brief Which cache?: redis";
    let got_notice = format!("got: [Sambl message {notice}]");
    f.pump_until("both submitted and marked delivered", |f| {
        let output = String::from_utf8_lossy(&f.daemon.output(&agent)).into_owned();
        output.contains(answer)
            && output.contains(&got_notice)
            && f.daemon
                .journal
                .messages()
                .unwrap()
                .iter()
                .filter(|message| message.to == agent.0)
                .all(|message| message.delivered_at.is_some())
    });
    f.pump_for(3_000);
    let output = String::from_utf8_lossy(&f.daemon.output(&agent)).into_owned();
    assert_eq!(output.matches(&got_notice).count(), 1, "{output}");
    assert_eq!(output.matches(answer).count(), 1, "{output}");
    assert!(
        output.find(&got_notice) < output.find(answer),
        "the notice first: {output}"
    );
    f.daemon
        .execute(Command::AgentKill { agent_id: agent })
        .unwrap();
}
