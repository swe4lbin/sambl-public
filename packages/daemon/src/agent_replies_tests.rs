//! Agent replies as chat lines (`agent_replies`): turn ends reported the way
//! the Claude Code Stop hook reports them (`AgentWaiting`), in panes of the
//! fake `claude` from `sambl-test-fakes`. Never a real agent.

use crate::trust_tests::{typed, Fixture};
use crate::*;

/// A plan whose fake Claude starts at its prompt (no trust prompt).
fn plan(f: &mut Fixture, tag: &str) -> RunId {
    let (run, root) = f.plan(tag, "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    run
}

fn stop(f: &mut Fixture, run: &RunId, agent: &AgentId, message: &str) {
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

fn replies(f: &Fixture, run: &RunId) -> Vec<OrchestrationMessage> {
    f.daemon
        .journal
        .messages_of_run(run)
        .unwrap()
        .into_iter()
        .filter(|message| message.message_type == AGENT_REPLY_MESSAGE)
        .collect()
}

fn questions(f: &Fixture) -> usize {
    f.daemon
        .attention()
        .unwrap()
        .iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_QUESTION))
        .count()
}

#[test]
fn agent_replies_of_an_orchestrator_become_one_chat_line_per_turn() {
    let mut f = Fixture::new("reply-orch");
    let run = plan(&mut f, "repo");
    let (agent, tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    let reply = "I split the stage in two.\n\nTL;DR: Split it; both halves are queued. Should I start them?";
    stop(&mut f, &run, &agent, reply);
    // The Stop hook fired again for the same turn.
    stop(&mut f, &run, &agent, reply);
    f.pump_for(300);
    let lines = replies(&f, &run);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = &lines[0];
    assert_eq!(line.from, agent.0);
    assert_eq!(line.to, "user");
    assert_eq!(line.body, reply);
    assert_eq!(
        line.subject,
        "Split it; both halves are queued. Should I start them?"
    );
    assert!(line.delivered_at.is_some());
    assert!(line.queued_for.is_none() && line.attention_id.is_none());
    assert_eq!(
        f.daemon.delivery(&line.id).unwrap(),
        crate::messages::Delivery::Delivered
    );
    // Never typed anywhere, never a question; the waiting item stays.
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert!(!keys.contains("Split it"), "{keys:?}");
    assert_eq!(questions(&f), 0);
    assert!(f
        .daemon
        .attention()
        .unwrap()
        .iter()
        .any(|item| item.id == waiting_attention_id(&agent)));

    // An empty reply is no line; the next turn's is.
    stop(&mut f, &run, &agent, "  \n");
    stop(&mut f, &run, &agent, "Started both.");
    let lines = replies(&f, &run);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[1].body, "Started both.");
    // A long reply is cut with a note.
    stop(&mut f, &run, &agent, &"word ".repeat(3000));
    let last = replies(&f, &run).pop().unwrap();
    assert!(
        last.body
            .ends_with("(cut at 8000 characters; the whole reply is in its terminal)"),
        "{}",
        last.body
    );
}

#[test]
fn agent_replies_of_a_session_agent_become_chat_lines() {
    let mut f = Fixture::new("reply-session");
    let plan_run = plan(&mut f, "repo");
    let session = Run {
        id: RunId("session-1".into()),
        kind: RunKind::Session,
        ..f.daemon.run_by_id(&plan_run).unwrap()
    };
    f.daemon
        .journal
        .append(&Event::SessionCreated {
            run: session.clone(),
        })
        .unwrap();
    let (agent, _tee) = f.spawn(&session.id, "pane-session");
    f.pump_for(200);
    stop(
        &mut f,
        &session.id,
        &agent,
        "The cart total now includes tax.",
    );
    let lines = replies(&f, &session.id);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].from, agent.0);
    assert_eq!(lines[0].run_id, session.id);
    assert!(replies(&f, &plan_run).is_empty());
}

#[test]
fn agent_replies_of_a_worker_need_the_user_to_have_written_to_it() {
    let mut f = Fixture::new("reply-worker");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-attempt-w");
    f.daemon
        .journal
        .append(&Event::AttemptCreated {
            attempt: StageAttempt {
                briefed_knowledge: Vec::new(),
                start_commits: Vec::new(),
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
                cloud: None,
                handover: None,
                brief_sections: None,
            },
        })
        .unwrap();
    f.pump_for(200);
    stop(&mut f, &run, &agent, "Implemented the parser; tests pass.");
    assert!(replies(&f, &run).is_empty(), "worker noise stays out");
    // The orchestrator writing to it does not count.
    f.daemon
        .execute(Command::MessageSend {
            run_id: run.clone(),
            from: "orchestrator".into(),
            to: agent.0.clone(),
            message_type: "message".into(),
            subject: "Next".into(),
            body: "Carry on.".into(),
            stage_id: None,
            attempt_id: None,
            forward_of: None,
            urgent: false,
        })
        .unwrap();
    stop(&mut f, &run, &agent, "Carried on.");
    assert!(replies(&f, &run).is_empty());
    f.daemon
        .execute(Command::MessageSend {
            run_id: run.clone(),
            from: "user".into(),
            to: agent.0.clone(),
            message_type: "message".into(),
            subject: "Dates".into(),
            body: "Use ISO dates.".into(),
            stage_id: None,
            attempt_id: None,
            forward_of: None,
            urgent: false,
        })
        .unwrap();
    stop(&mut f, &run, &agent, "Switched to ISO dates.");
    let lines = replies(&f, &run);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].attempt_id.as_deref(), Some("attempt-w"));
    assert_eq!(lines[0].stage_id, Some(StageId("stage-w".into())));
    // Once its attempt ended, nothing.
    f.daemon
        .journal
        .append(&Event::AttemptFinished {
            attempt_id: "attempt-w".into(),
            status: AttemptStatus::Succeeded,
            finished_at: "1".into(),
            exit_reason: None,
        })
        .unwrap();
    stop(&mut f, &run, &agent, "Anything else?");
    assert_eq!(replies(&f, &run).len(), 1);
    assert_eq!(questions(&f), 0);
}

/// What Claude Code's UserPromptSubmit hook sends when a prompt is submitted.
fn prompt_submitted(f: &mut Fixture, run: &RunId, agent: &AgentId) {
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
}

#[test]
fn an_equal_reply_to_a_new_prompt_is_a_new_chat_line() {
    // Seen with the real Claude Code (verify-agent-replies-e2e.mjs): the
    // user asked twice, Claude answered the same both times, and the second
    // answer never reached the chat, leaving the user's line unanswered.
    let mut f = Fixture::new("reply-same");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    prompt_submitted(&mut f, &run, &agent);
    stop(&mut f, &run, &agent, "TL;DR: noted");
    prompt_submitted(&mut f, &run, &agent);
    stop(&mut f, &run, &agent, "TL;DR: noted");
    assert_eq!(replies(&f, &run).len(), 2);
    // The same turn's Stop again, with no prompt between: no line.
    stop(&mut f, &run, &agent, "TL;DR: noted");
    assert_eq!(replies(&f, &run).len(), 2);
    // Another agent's prompt does not count for this pane.
    let (other, _other_tee) = f.spawn(&run, "pane-other");
    f.pump_for(200);
    prompt_submitted(&mut f, &run, &other);
    stop(&mut f, &run, &agent, "TL;DR: noted");
    assert_eq!(replies(&f, &run).len(), 2);
}

#[test]
fn an_agent_that_wrote_to_the_user_this_turn_makes_no_second_line() {
    // Seen with the real Claude Code when a typed message from the user
    // still ended with "Reply: sambl message send ... --to user": the
    // orchestrator answered that way, and the phone chat showed the answer
    // twice. An agent may still write to the user itself.
    let mut f = Fixture::new("reply-wrote");
    let run = plan(&mut f, "repo");
    let (agent, _tee) = f.spawn(&run, "pane-orch");
    f.pump_for(200);
    let wrote = |f: &mut Fixture, body: &str| {
        f.daemon
            .execute(Command::MessageSend {
                run_id: run.clone(),
                from: agent.0.clone(),
                to: "user".into(),
                message_type: "message".into(),
                subject: body.into(),
                body: body.into(),
                stage_id: None,
                attempt_id: None,
                forward_of: None,
                urgent: false,
            })
            .unwrap();
    };
    prompt_submitted(&mut f, &run, &agent);
    wrote(&mut f, "17 x 23 is 391.");
    stop(&mut f, &run, &agent, "Sent the answer.\n\nTL;DR: 391");
    assert!(replies(&f, &run).is_empty(), "{:?}", replies(&f, &run));
    // The next turn answers in its terminal only: a line.
    prompt_submitted(&mut f, &run, &agent);
    stop(&mut f, &run, &agent, "TL;DR: 42");
    assert_eq!(replies(&f, &run).len(), 1);
    // Its message of an earlier turn does not count for a later one.
    prompt_submitted(&mut f, &run, &agent);
    stop(&mut f, &run, &agent, "TL;DR: 43");
    assert_eq!(replies(&f, &run).len(), 2);
}
