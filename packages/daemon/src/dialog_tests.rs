//! Claude Code's own dialogs, held for by the daemon (`dialog`). The fake
//! `claude` from `sambl-test-fakes` opens one when its folder holds
//! `sambl-fake-dialog.txt` and logs the keys it gets there to
//! `sambl-fake-dialog-keys.txt`; the tests also record every byte the
//! daemon writes into the pane. Never a real agent.

use crate::trust_tests::{typed, Fixture};
use crate::*;
use std::time::{Duration, Instant};

fn dialog_items(f: &Fixture) -> Vec<AttentionItem> {
    f.daemon
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_CLAUDE_DIALOG))
        .collect()
}

fn dialog_keys(root: &Path) -> Option<String> {
    std::fs::read_to_string(root.join("sambl-fake-dialog-keys.txt")).ok()
}

/// A plan whose fake Claude opens its dialog as it starts.
fn dialog_plan(f: &mut Fixture, tag: &str) -> (RunId, PathBuf) {
    let (run, root) = f.plan(tag, "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-dialog.txt"), "").unwrap();
    (run, root)
}

#[test]
fn a_message_waits_for_the_dialog_and_is_typed_once_it_closes() {
    let mut f = Fixture::new("dialog-message");
    let (run, root) = dialog_plan(&mut f, "repo");
    let (agent, tee) = f.spawn(&run, "pane-dialog");
    f.pump_until("the dialog attention item", |f| !dialog_items(f).is_empty());
    let items = dialog_items(&f);
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(
        item.id,
        claude_dialog_attention_id(&PaneId("pane-dialog".into()))
    );
    assert!(
        item.label
            .starts_with("Claude Code is showing a dialog in "),
        "{}",
        item.label
    );
    assert_eq!(item.run_id.as_ref(), Some(&run));
    assert_eq!(item.agent_id.as_ref(), Some(&agent));
    assert_eq!(
        item.screen_lines,
        vec![
            "Teach auto mode about your environment?".to_string(),
            "\u{276F} 1. Yes".into(),
            "2. Not now".into(),
            "3. Don't show again".into(),
            "Enter to confirm \u{00B7} Esc to cancel".into(),
        ]
    );

    // A message and a confirming submit key owed from before both wait.
    f.daemon
        .execute(Command::MessageSend {
            run_id: run.clone(),
            from: "tester".into(),
            to: agent.0.clone(),
            message_type: "note".into(),
            subject: "held".into(),
            body: "typed only after the dialog".into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        })
        .unwrap();
    let now = f.daemon.now();
    f.daemon.sleep.confirm.insert(
        "pane-dialog".into(),
        crate::deliver::Confirm::new(&agent, now, "typed before the dialog", false),
    );
    f.pump_for(3_000);
    assert!(typed(&tee).is_empty(), "no keys: {:?}", typed(&tee));
    assert_eq!(dialog_keys(&root), None);
    let message = f
        .daemon
        .snapshot()
        .unwrap()
        .messages
        .into_iter()
        .find(|message| message.subject == "held")
        .unwrap();
    assert_eq!(message.queued_for, Some(PaneId("pane-dialog".into())));
    assert!(message.delivered_at.is_none());
    assert_eq!(dialog_items(&f).len(), 1);

    // The user closes it; the message follows, once.
    f.daemon
        .execute(Command::SessionSend {
            agent_id: agent.clone(),
            text: "\x1b".into(),
            trace_id: "dialog-test".into(),
            raw: true,
        })
        .unwrap();
    f.pump_until("the held message to be typed", |f| {
        f.screen(&agent).contains("got: [Sambl message")
    });
    f.pump_for(3_000);
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert!(keys.starts_with('\x1b'), "Esc first: {keys:?}");
    assert_eq!(keys.matches("[Sambl message").count(), 1, "{keys:?}");
    assert_eq!(keys.matches("typed only after the dialog").count(), 1);
    assert_eq!(dialog_keys(&root).as_deref(), Some("esc\n"));
    let screen = f.screen(&agent);
    assert!(screen.contains("fake claude: dialog cancelled"), "{screen}");
    assert!(!screen.contains("dialog chose"), "{screen}");
    assert!(dialog_items(&f).is_empty());
    assert!(!f.daemon.claude_dialog_open(&agent));
    let message = f
        .daemon
        .snapshot()
        .unwrap()
        .messages
        .into_iter()
        .find(|message| message.subject == "held")
        .unwrap();
    assert!(message.delivered_at.is_some());
}

/// The user adds a knowledge entry to `run`'s workspace.
fn write_knowledge(f: &mut Fixture, run: &RunId, title: &str) {
    let root = f
        .daemon
        .snapshot()
        .unwrap()
        .runs
        .into_iter()
        .find(|candidate| candidate.id == *run)
        .unwrap()
        .root;
    f.daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: workspace_key(&root, run),
            entry_id: None,
            section: KnowledgeSection::Run,
            title: title.into(),
            body: "node dev.cjs".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            retire: false,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
}

#[test]
fn a_knowledge_update_is_never_typed_before_or_after_the_dialog() {
    let mut f = Fixture::new("dialog-knowledge");
    let (run, root) = dialog_plan(&mut f, "repo");
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: run.clone(),
            pane_id: PaneId("pane-orch".into()),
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
    let (agent, tee) = f.tee("pane-orch");
    f.pump_until("the dialog attention item", |f| !dialog_items(f).is_empty());

    write_knowledge(&mut f, &run, "Held entry");
    f.pump_for(2_000);
    assert!(typed(&tee).is_empty(), "no keys: {:?}", typed(&tee));
    assert_eq!(dialog_keys(&root), None);

    f.daemon
        .execute(Command::SessionSend {
            agent_id: agent.clone(),
            text: "\x1b".into(),
            trace_id: "dialog-test".into(),
            raw: true,
        })
        .unwrap();
    f.pump_until("the dialog to close", |f| dialog_items(f).is_empty());
    write_knowledge(&mut f, &run, "Start the app");
    f.pump_for(3_000);
    // Only the user's Esc went in; both entries wait in the digest.
    assert_eq!(typed(&tee), b"\x1b".to_vec());
    let digest = f.daemon.knowledge_digests.line(&agent).unwrap();
    assert!(digest.contains("Held entry"), "{digest}");
    assert!(digest.contains("Start the app"), "{digest}");
}

/// A plan whose fake Claude reads the first submit key after a paste as
/// part of it, as Claude Code under load does.
fn slow_plan(f: &mut Fixture, tag: &str) -> (RunId, PathBuf) {
    let (run, root) = f.plan(tag, "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-slow-submit.txt"), "").unwrap();
    (run, root)
}

fn send(f: &mut Fixture, run: &RunId, to: &AgentId, body: &str) {
    f.daemon
        .execute(Command::MessageSend {
            run_id: run.clone(),
            from: "tester".into(),
            to: to.0.clone(),
            message_type: "note".into(),
            subject: body.into(),
            body: body.into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        })
        .unwrap();
}

fn raw(f: &mut Fixture, agent: &AgentId, text: &str) {
    f.daemon
        .execute(Command::SessionSend {
            agent_id: agent.clone(),
            text: text.into(),
            trace_id: "dialog-test".into(),
            raw: true,
        })
        .unwrap();
}

fn message_by_subject(f: &Fixture, subject: &str) -> OrchestrationMessage {
    f.daemon
        .snapshot()
        .unwrap()
        .messages
        .into_iter()
        .find(|message| message.subject == subject)
        .unwrap()
}

#[test]
fn the_confirming_submit_key_goes_only_while_the_box_still_shows_the_text() {
    let mut f = Fixture::new("dialog-slow");
    let (run, _) = slow_plan(&mut f, "repo");
    let (agent, tee) = f.spawn(&run, "pane-slow");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    send(&mut f, &run, &agent, "left in the box");
    // Typed at once, but delivered only once its submit shows.
    assert!(message_by_subject(&f, "left in the box")
        .delivered_at
        .is_none());
    f.pump_until("the confirming key to submit it", |f| {
        f.screen(&agent).contains("got: [Sambl message")
    });
    f.pump_until("the message delivered", |f| {
        message_by_subject(f, "left in the box")
            .delivered_at
            .is_some()
    });
    f.pump_for(2_000);
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert!(keys.ends_with("'...'\x1b[201~\r\r"), "{keys:?}");
    assert_eq!(keys.matches('\r').count(), 2, "{keys:?}");
}

/// Text the screen already shows from before (a restart notice is the
/// same text each time) is no sign its new submit went: the keys the
/// agent dropped are typed again. It passed as sent, and the next message
/// was typed behind a notice still in the box (2026-11-05).
#[test]
fn text_already_on_screen_is_typed_again_when_its_keys_were_dropped() {
    let mut f = Fixture::new("dialog-same-text");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-turn-end.txt"), "1500 quiet").unwrap();
    f.daemon.set_wake_tuning(WakeTuning {
        submit_seen_grace_ms: 2_000,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-same-text");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    raw(&mut f, &agent, "the same words each time\r");
    f.pump_until("the first one taken", |f| {
        f.screen(&agent).contains("got: the same words each time")
    });
    raw(&mut f, &agent, "end turn\r");
    f.pump_until("the fake to stop reading", |f| {
        f.screen(&agent).contains("got: end turn")
    });
    f.daemon
        .send_to_agent(&agent, "the same words each time".into(), "test")
        .unwrap();
    f.pump_until("the dropped text typed again and taken", |f| {
        String::from_utf8_lossy(&f.daemon.output(&agent))
            .matches("got: the same words each time")
            .count()
            == 2
    });
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    // Once by hand, then dropped and typed again by the daemon.
    assert_eq!(
        keys.matches("the same words each time").count(),
        3,
        "{keys:?}"
    );
}

/// Keys the agent dropped (the fake's quiet turn end: it reads none and
/// flushes them, its box still looking idle): the box is empty afterwards
/// but nothing was submitted. The message is not marked delivered, is
/// typed again, and is delivered once its submit shows.
#[test]
fn a_message_whose_keys_were_dropped_is_typed_again_before_it_is_delivered() {
    let mut f = Fixture::new("dialog-dropped");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-turn-end.txt"), "1500 quiet").unwrap();
    f.daemon.set_wake_tuning(WakeTuning {
        submit_seen_grace_ms: 2_000,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-dropped");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    raw(&mut f, &agent, "end turn\r");
    f.pump_until("the fake to stop reading", |f| {
        f.screen(&agent).contains("got: end turn")
    });
    send(&mut f, &run, &agent, "dropped once");
    assert!(message_by_subject(&f, "dropped once")
        .delivered_at
        .is_none());
    f.pump_until("the message delivered", |f| {
        message_by_subject(f, "dropped once").delivered_at.is_some()
    });
    assert!(f.screen(&agent).contains("got: [Sambl message"));
    f.pump_for(3_000);
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(keys.matches("[Sambl message").count(), 2, "{keys:?}");
    let output = String::from_utf8_lossy(&f.daemon.output(&agent)).into_owned();
    assert_eq!(output.matches("got: [Sambl message").count(), 1, "{output}");
}

/// The live test's duplicate (stage "Verify follow-ups with real Claude"):
/// Claude Code took a brief answer typed while it ended a turn, but wrote
/// the prompt only 2.1 s later, after the confirming look (1.5 s) found the
/// box empty and the transcript without it; the answer was typed again and
/// reached Claude twice. Text that left the box is looked for a while
/// before it is typed again (the fake's `sambl-fake-late-show.txt`).
#[test]
fn a_message_taken_late_is_not_typed_twice() {
    let mut f = Fixture::new("dialog-late");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-late-show.txt"), "2500").unwrap();
    let (agent, tee) = f.spawn(&run, "pane-late");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    send(&mut f, &run, &agent, "taken late");
    f.pump_until("the message delivered", |f| {
        message_by_subject(f, "taken late").delivered_at.is_some()
    });
    assert!(f.screen(&agent).contains("got: [Sambl message"));
    f.pump_for(4_000);
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(keys.matches("[Sambl message").count(), 1, "{keys:?}");
    let output = String::from_utf8_lossy(&f.daemon.output(&agent)).into_owned();
    assert_eq!(output.matches("got: [Sambl message").count(), 1, "{output}");
}

/// A busy Claude Code 2.1.283 on Windows kept only the last of the key
/// events a message was typed as: the end of its reply hint (`y '...'`)
/// was submitted as a prompt of its own, again on every retype, 40 times
/// for one orchestrator (2026-10-29). The fake loses the start of text
/// typed as keys at each LF and is busy for a while after each prompt;
/// multi-line messages sent in a row reach it whole, once each, as
/// pastes: one prompt per message and no fragments.
#[test]
fn multi_line_messages_reach_a_busy_claude_whole_and_once() {
    let mut f = Fixture::new("dialog-lost-start");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-lost-start.txt"), "4000").unwrap();
    let (agent, tee) = f.spawn(&run, "pane-lost-start");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    let bodies = [
        "Release trees ready.\nNOT YET GREEN: regression queued on the check host.",
        "Second report\nwith\nfour lines",
        "Third one,\nwith a quote ' and \"double\" quotes",
    ];
    for (n, body) in bodies.iter().enumerate() {
        f.daemon
            .execute(Command::MessageSend {
                run_id: run.clone(),
                from: "agent-sender".into(),
                to: agent.0.clone(),
                message_type: "message".into(),
                subject: format!("report {n}"),
                body: (*body).into(),
                stage_id: None,
                attempt_id: None,
                urgent: false,
                forward_of: None,
            })
            .unwrap();
    }
    f.pump_until("every message delivered", |f| {
        (0..bodies.len()).all(|n| {
            message_by_subject(f, &format!("report {n}"))
                .delivered_at
                .is_some()
        })
    });
    f.pump_for(3_000);
    let prompts = std::fs::read_to_string(root.join("sambl-fake-prompts.txt")).unwrap();
    let prompts: Vec<&str> = prompts.lines().collect();
    assert_eq!(prompts.len(), bodies.len(), "{prompts:#?}");
    for (prompt, body) in prompts.iter().zip(bodies) {
        assert!(prompt.starts_with("[Sambl message message-"), "{prompt}");
        assert!(prompt.contains(&body.replace('\n', "\\n")), "{prompt}");
        assert!(
            prompt.ends_with("\\nReply: sambl message send --to \"agent-sender\" --body '...'"),
            "{prompt}"
        );
    }
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(
        keys.matches("\x1b[200~[Sambl message").count(),
        bodies.len(),
        "{keys:?}"
    );
    assert!(held_items(&f).is_empty());
}

/// Keys dropped every time: after the last retype the message is held, the
/// input-held item says so and offers Type anyway, which types it once
/// more and takes it as sent.
#[test]
fn a_message_that_never_shows_as_sent_is_held_for_the_user() {
    let mut f = Fixture::new("dialog-unconfirmed");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-turn-end.txt"), "6000 quiet").unwrap();
    f.daemon.set_wake_tuning(WakeTuning {
        confirm_submit_ms: 300,
        submit_seen_grace_ms: 300,
        delivery_gap_ms: 300,
        hold_attention_ms: 500,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-unconfirmed");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    raw(&mut f, &agent, "end turn\r");
    f.pump_until("the fake to stop reading", |f| {
        f.screen(&agent).contains("got: end turn")
    });
    send(&mut f, &run, &agent, "never shows");
    f.pump_until("the held item", |f| !held_items(f).is_empty());
    let item = &held_items(&f)[0];
    assert!(item.type_anyway, "{item:?}");
    assert!(item.label.contains("holding 1 message"), "{}", item.label);
    assert!(
        item.label.contains("never saw the agent take it"),
        "{}",
        item.label
    );
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(keys.matches("[Sambl message").count(), 3, "{keys:?}");
    assert!(message_by_subject(&f, "never shows").delivered_at.is_none());

    f.pump_until("the fake to read again", |f| {
        f.screen(&agent).contains("turn ended")
    });
    f.daemon
        .execute(Command::InputTypeAnyway {
            agent_id: agent.clone(),
        })
        .unwrap();
    f.pump_until("the message delivered", |f| {
        message_by_subject(f, "never shows").delivered_at.is_some()
    });
    f.pump_until("the item to clear", |f| held_items(f).is_empty());
    assert!(f.screen(&agent).contains("got: [Sambl message"));
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(keys.matches("[Sambl message").count(), 4, "{keys:?}");
}

/// The same hold ends without the user once the agent finishes a turn:
/// that shows it takes input, so the held message goes again by itself
/// (it used to hold every later message, 69 for one orchestrator).
#[test]
fn a_held_message_goes_again_once_the_agent_finishes_a_turn() {
    let mut f = Fixture::new("dialog-unconfirmed-turn");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-turn-end.txt"), "6000 quiet").unwrap();
    f.daemon.set_wake_tuning(WakeTuning {
        confirm_submit_ms: 300,
        submit_seen_grace_ms: 300,
        delivery_gap_ms: 300,
        hold_attention_ms: 500,
        turn_end_settle_ms: 100,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-unconfirmed-turn");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    raw(&mut f, &agent, "end turn\r");
    f.pump_until("the fake to stop reading", |f| {
        f.screen(&agent).contains("got: end turn")
    });
    send(&mut f, &run, &agent, "goes later");
    f.pump_until("the held item", |f| !held_items(f).is_empty());
    assert!(message_by_subject(&f, "goes later").delivered_at.is_none());

    f.pump_until("the fake to read again", |f| {
        f.screen(&agent).contains("turn ended")
    });
    // Its Stop hook reports the turn end.
    f.daemon.turn_ended(&agent);
    f.pump_until("the message delivered", |f| {
        message_by_subject(f, "goes later").delivered_at.is_some()
    });
    f.pump_until("the item to clear", |f| held_items(f).is_empty());
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(keys.matches("[Sambl message").count(), 4, "{keys:?}");
}

/// Without a turn end or the user, held text goes once more by itself
/// after the input box stayed empty and idle for `auto_resume_ms`: after a
/// daemon restart every resumed pane used to wait for Type anyway.
#[test]
fn a_held_message_goes_again_by_itself_once_the_box_stays_idle() {
    let mut f = Fixture::new("dialog-unconfirmed-idle");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-turn-end.txt"), "6000 quiet").unwrap();
    f.daemon.set_wake_tuning(WakeTuning {
        confirm_submit_ms: 300,
        submit_seen_grace_ms: 300,
        delivery_gap_ms: 300,
        hold_attention_ms: 500,
        auto_resume_ms: 8_000,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-unconfirmed-idle");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    raw(&mut f, &agent, "end turn\r");
    f.pump_until("the fake to stop reading", |f| {
        f.screen(&agent).contains("got: end turn")
    });
    send(&mut f, &run, &agent, "goes by itself");
    f.pump_until("the held item", |f| !held_items(f).is_empty());
    assert!(held_items(&f)[0].type_anyway);
    f.pump_until("the fake to read again", |f| {
        f.screen(&agent).contains("turn ended")
    });
    assert!(message_by_subject(&f, "goes by itself")
        .delivered_at
        .is_none());
    f.pump_until("the message delivered", |f| {
        message_by_subject(f, "goes by itself")
            .delivered_at
            .is_some()
    });
    f.pump_until("the item to clear", |f| held_items(f).is_empty());
    assert!(f.screen(&agent).contains("got: [Sambl message"));
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(keys.matches("[Sambl message").count(), 4, "{keys:?}");
}

/// Held text never goes by itself while a dialog covers the input box
/// (here Claude Code's "Teach auto mode" question): that hold is right.
#[test]
fn held_text_does_not_go_by_itself_while_a_dialog_shows() {
    let mut f = Fixture::new("dialog-unconfirmed-dialog");
    let (run, root) = dialog_plan(&mut f, "repo");
    f.daemon.set_wake_tuning(WakeTuning {
        hold_attention_ms: 100,
        auto_resume_ms: 100,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-unconfirmed-dialog");
    f.pump_until("the dialog attention item", |f| !dialog_items(f).is_empty());
    // Text typed before the dialog never showed as sent.
    f.daemon.sleep.unconfirmed.insert(agent.0.clone());
    send(&mut f, &run, &agent, "waits for the dialog");
    f.pump_for(3_000);
    assert_eq!(
        f.daemon.input_hold(&agent),
        Some(crate::deliver::Hold::Dialog)
    );
    assert!(f.daemon.sleep.unconfirmed.contains(&agent.0), "still held");
    assert!(!f.daemon.sleep.auto_resumed.contains(&agent.0));
    assert!(message_by_subject(&f, "waits for the dialog")
        .delivered_at
        .is_none());
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert!(!keys.contains("[Sambl message"), "{keys:?}");
    assert_eq!(
        dialog_keys(&root).unwrap_or_default(),
        "",
        "no key into the dialog"
    );
}

#[test]
fn text_the_user_left_in_the_box_holds_messages_and_raises_an_item() {
    let mut f = Fixture::new("dialog-user-text");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    f.daemon.set_wake_tuning(WakeTuning {
        hold_attention_ms: 500,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-user");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    raw(&mut f, &agent, "half typed");
    f.pump_until("the user's text in the box", |f| {
        f.daemon.input_hold(&agent) == Some(crate::deliver::Hold::Typed)
    });
    send(&mut f, &run, &agent, "not mixed in");
    let held = |f: &Fixture| {
        f.daemon
            .attention()
            .unwrap()
            .into_iter()
            .filter(|item| item.kind.as_deref() == Some(ATTENTION_INPUT_HELD))
            .collect::<Vec<_>>()
    };
    f.pump_until("the held item", |f| !held(f).is_empty());
    let item = &held(&f)[0];
    assert_eq!(
        item.id,
        input_held_attention_id(&PaneId("pane-user".into()))
    );
    assert!(item.label.contains("holding 1 message"), "{}", item.label);
    assert!(item.label.contains("holds text"), "{}", item.label);
    assert!(
        item.screen_lines
            .iter()
            .any(|line| line.contains("half typed")),
        "{:?}",
        item.screen_lines
    );
    assert_eq!(
        String::from_utf8_lossy(&typed(&tee)),
        "half typed",
        "nothing typed after the user's text"
    );
    assert!(message_by_subject(&f, "not mixed in")
        .delivered_at
        .is_none());

    // The user sends their line; the message follows on its own.
    raw(&mut f, &agent, "\r");
    f.pump_until("the held message", |f| {
        f.screen(&agent).contains("got: [Sambl message")
    });
    f.pump_until("the item to clear", |f| held(f).is_empty());
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    let message = keys
        .strip_prefix("half typed\r")
        .expect("the user's line first");
    assert!(message.starts_with("\x1b[200~[Sambl message"), "{keys:?}");
    assert!(f.screen(&agent).contains("got: half typed"));
}

#[test]
fn keys_typed_during_a_submit_wait_for_its_confirming_key() {
    let mut f = Fixture::new("dialog-user-keys");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    let (agent, tee) = f.spawn(&run, "pane-keys");
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    send(&mut f, &run, &agent, "first");
    raw(&mut f, &agent, "x");
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert!(keys.ends_with("'...'\x1b[201~\r"), "held: {keys:?}");
    f.pump_until("the held key", |_| {
        String::from_utf8_lossy(&typed(&tee)).ends_with('x')
    });
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert!(keys.ends_with("'...'\x1b[201~\rx"), "{keys:?}");
}

#[test]
fn daemon_notices_and_typed_lines_wait_for_the_dialog_in_order() {
    let mut f = Fixture::new("dialog-notices");
    let (run, root) = dialog_plan(&mut f, "repo");
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: run.clone(),
            pane_id: PaneId("pane-orch".into()),
            profile: AgentProfile {
                allowed_tools: Vec::new(),
                skip_permissions: None,
                permission_mode: None,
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
    let (agent, tee) = f.tee("pane-orch");
    f.pump_until("the dialog attention item", |f| !dialog_items(f).is_empty());
    // The plan settings line and a typed session-send line: both "1."-free,
    // but even so never typed into the dialog.
    let mut settings = f
        .daemon
        .snapshot()
        .unwrap()
        .runs
        .into_iter()
        .find(|candidate| candidate.id == run)
        .unwrap()
        .settings;
    settings.granularity = match settings.granularity {
        PlanningGranularity::Broad => PlanningGranularity::Focused,
        _ => PlanningGranularity::Broad,
    };
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: run.clone(),
            settings,
        })
        .unwrap();
    f.daemon
        .execute(Command::SessionSend {
            agent_id: agent.clone(),
            text: "1. typed by the user".into(),
            trace_id: "dialog-test".into(),
            raw: false,
        })
        .unwrap();
    f.pump_for(2_000);
    assert!(typed(&tee).is_empty(), "no keys: {:?}", typed(&tee));
    assert_eq!(dialog_keys(&root), None);

    raw(&mut f, &agent, "\x1b");
    f.pump_until("both, after the dialog", |f| {
        let screen = f.screen(&agent);
        screen.contains("got: Plan settings changed")
            && screen.contains("got: 1. typed by the user")
    });
    f.pump_for(3_000);
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    let rest = keys.strip_prefix('\x1b').expect("Esc first");
    assert!(
        rest.starts_with("\x1b[200~Plan settings changed"),
        "{rest:?}"
    );
    assert!(
        rest.ends_with("\x1b[200~1. typed by the user\x1b[201~\r"),
        "{rest:?}"
    );
    assert_eq!(rest.matches('\r').count(), 2, "{rest:?}");
    assert_eq!(dialog_keys(&root).as_deref(), Some("esc\n"));
}

#[test]
fn an_omp_pane_without_its_input_box_gets_nothing_typed() {
    let mut f = Fixture::new("dialog-omp");
    // The fake omp draws the trust prompt here: a screen omp never shows,
    // so as unknown as a login or update screen.
    let (run, root) = f.plan("repo", "no");
    f.daemon.set_wake_tuning(WakeTuning {
        hold_attention_ms: 500,
        ..WakeTuning::default()
    });
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: run.clone(),
            pane_id: PaneId("pane-omp".into()),
            profile: AgentProfile {
                allowed_tools: Vec::new(),
                skip_permissions: None,
                permission_mode: None,
                name: "worker".into(),
                binary: "omp".into(),
                args: Vec::new(),
                profile: String::new(),
                native_session: None,
                claude_account: None,
                claude_fork_from: None,
            },
        })
        .unwrap();
    let (agent, tee) = f.tee("pane-omp");
    f.pump_until("the prompt", |f| f.screen(&agent).contains("Yes, I trust"));
    send(&mut f, &run, &agent, "for omp");
    f.pump_until("the held item", |f| {
        f.daemon
            .attention()
            .unwrap()
            .iter()
            .any(|item| item.kind.as_deref() == Some(ATTENTION_INPUT_HELD))
    });
    assert!(typed(&tee).is_empty(), "no keys: {:?}", typed(&tee));
    assert_eq!(
        std::fs::read_to_string(root.join("sambl-fake-trust-keys.txt")).ok(),
        None
    );
    // Answered by hand: its input box comes up and the message follows.
    raw(&mut f, &agent, "\x1b[B");
    f.pump_for(500);
    raw(&mut f, &agent, "\r");
    f.pump_until("the message", |f| {
        f.screen(&agent).contains("got: [Sambl message")
    });
    f.pump_until("the item to clear", |f| {
        !f.daemon
            .attention()
            .unwrap()
            .iter()
            .any(|item| item.kind.as_deref() == Some(ATTENTION_INPUT_HELD))
    });
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(keys.matches("[Sambl message").count(), 1, "{keys:?}");
    assert!(keys.ends_with("'...'\r\n"), "{keys:?}");
}

#[test]
fn a_dialog_opened_later_holds_what_follows_and_the_item_goes_with_the_agent() {
    let mut f = Fixture::new("dialog-later");
    let (run, root) = dialog_plan(&mut f, "repo");
    let (agent, tee) = f.spawn(&run, "pane-later");
    f.pump_until("the dialog attention item", |f| !dialog_items(f).is_empty());
    let raw = |f: &mut Fixture, text: &str| {
        f.daemon
            .execute(Command::SessionSend {
                agent_id: agent.clone(),
                text: text.into(),
                trace_id: "dialog-test".into(),
                raw: true,
            })
            .unwrap();
    };
    raw(&mut f, "\x1b");
    f.pump_until("the item to clear", |f| dialog_items(f).is_empty());
    // With no dialog up, a message is typed at once.
    let send = |f: &mut Fixture, body: &str| {
        f.daemon
            .execute(Command::MessageSend {
                run_id: run.clone(),
                from: "tester".into(),
                to: agent.0.clone(),
                message_type: "note".into(),
                subject: body.into(),
                body: body.into(),
                stage_id: None,
                attempt_id: None,
                urgent: false,
                forward_of: None,
            })
            .unwrap();
    };
    send(&mut f, "first note");
    f.pump_until("the first note", |f| {
        f.screen(&agent).contains("first note")
    });
    // The user opens the dialog again; the next message waits for it.
    raw(&mut f, "dialog\r");
    f.pump_until("the dialog again", |f| !dialog_items(f).is_empty());
    let before = typed(&tee).len();
    send(&mut f, "second note");
    f.pump_for(2_000);
    let after = String::from_utf8_lossy(&typed(&tee)[before..]).into_owned();
    assert!(!after.contains("second note"), "{after:?}");
    assert_eq!(dialog_keys(&root).as_deref(), Some("esc\n"));
    f.daemon
        .execute(Command::AgentKill {
            agent_id: agent.clone(),
        })
        .unwrap();
    f.pump_until("the item to go with the agent", |f| {
        dialog_items(f).is_empty()
    });
}

fn held_items(f: &Fixture) -> Vec<AttentionItem> {
    f.daemon
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_INPUT_HELD))
        .collect()
}

/// An input box the detection does not know (a future agent layout) must
/// never stall a plan silently: after a minute the held item says so,
/// shows the screen and offers Type anyway, which types the held text with
/// its submit key and the confirming one. Only for that episode: what is
/// sent later waits again.
#[test]
fn an_unrecognised_input_box_offers_to_type_anyway() {
    let mut f = Fixture::new("dialog-odd-box");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-odd-box.txt"), "").unwrap();
    f.daemon.set_wake_tuning(WakeTuning {
        hold_attention_ms: 500,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-odd");
    f.pump_until("the odd box", |f| {
        f.screen(&agent).contains("Sambl does not know")
    });
    // Nothing is held: nothing to type.
    let refused = f
        .daemon
        .execute(Command::InputTypeAnyway {
            agent_id: agent.clone(),
        })
        .unwrap_err();
    assert!(refused.to_string().contains("nothing is held"), "{refused}");
    send(&mut f, &run, &agent, "typed anyway");
    f.pump_until("the held item", |f| !held_items(f).is_empty());
    let item = &held_items(&f)[0];
    assert!(item.type_anyway, "{item:?}");
    assert!(
        item.label
            .contains("detection may not recognise this agent's screen"),
        "{}",
        item.label
    );
    assert!(item.label.contains("holding 1 message"), "{}", item.label);
    assert!(
        item.screen_lines
            .iter()
            .any(|line| line.contains("Sambl does not know")),
        "{:?}",
        item.screen_lines
    );
    assert!(typed(&tee).is_empty(), "{:?}", typed(&tee));

    f.daemon
        .execute(Command::InputTypeAnyway {
            agent_id: agent.clone(),
        })
        .unwrap();
    f.pump_until("the held message", |f| {
        f.screen(&agent).contains("got: [Sambl message")
    });
    f.pump_until("the item to clear", |f| held_items(f).is_empty());
    f.pump_for(2_000);
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert!(keys.starts_with("\x1b[200~[Sambl message"), "{keys:?}");
    // Its submit key and the confirming one, nothing else.
    assert!(keys.ends_with("'...'\x1b[201~\r\r"), "{keys:?}");
    assert_eq!(keys.matches('\r').count(), 2, "{keys:?}");
    assert!(message_by_subject(&f, "typed anyway")
        .delivered_at
        .is_some());

    // The next message waits again.
    send(&mut f, &run, &agent, "held again");
    f.pump_for(1_500);
    assert_eq!(typed(&tee).len(), keys.len());
    assert!(message_by_subject(&f, "held again").delivered_at.is_none());
}

/// Type anyway never types into a dialog: refused, and the text waits.
#[test]
fn type_anyway_is_refused_while_a_dialog_is_up() {
    let mut f = Fixture::new("dialog-anyway");
    let (run, _) = dialog_plan(&mut f, "repo");
    let (agent, tee) = f.spawn(&run, "pane-anyway");
    f.pump_until("the dialog attention item", |f| !dialog_items(f).is_empty());
    send(&mut f, &run, &agent, "not into the dialog");
    let refused = f
        .daemon
        .execute(Command::InputTypeAnyway {
            agent_id: agent.clone(),
        })
        .unwrap_err();
    assert!(refused.to_string().contains("dialog"), "{refused}");
    f.pump_for(1_000);
    assert!(typed(&tee).is_empty(), "{:?}", typed(&tee));
}

/// Claude Code draws a prompt suggestion, dim, in its empty box after a
/// turn: nothing was typed, so a message goes in at once (it was held
/// until someone typed: stage-89445, run 5). Text the user typed over the
/// suggestion still holds.
#[test]
fn a_dim_prompt_suggestion_in_the_box_does_not_hold_messages() {
    let mut f = Fixture::new("dialog-suggestion");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(
        root.join("sambl-fake-suggestion.txt"),
        "run it in the background instead",
    )
    .unwrap();
    f.daemon.set_wake_tuning(WakeTuning {
        hold_attention_ms: 500,
        ..WakeTuning::default()
    });
    let (agent, tee) = f.spawn(&run, "pane-suggest");
    f.pump_until("the suggestion", |f| {
        f.screen(&agent)
            .contains("\u{276F} run it in the background instead")
    });
    assert!(f.screen(&agent).contains("prompt suggestions on"));
    assert_eq!(f.daemon.input_hold(&agent), None);

    let sent = Instant::now();
    send(&mut f, &run, &agent, "goes in at once");
    f.pump_until("the message", |f| {
        message_by_subject(f, "goes in at once")
            .delivered_at
            .is_some()
    });
    assert!(
        sent.elapsed() < Duration::from_secs(5),
        "{:?}",
        sent.elapsed()
    );
    assert!(f.screen(&agent).contains("got: [Sambl message"));
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert_eq!(keys.matches("[Sambl message").count(), 1, "{keys:?}");
    assert!(held_items(&f).is_empty());

    // The suggestion is back; the user types over it.
    f.pump_until("the box idle again", |f| {
        f.daemon.input_hold(&agent).is_none()
    });
    raw(&mut f, &agent, "rerun");
    f.pump_until("the user's text in the box", |f| {
        f.daemon.input_hold(&agent) == Some(crate::deliver::Hold::Typed)
    });
    send(&mut f, &run, &agent, "waits for the user");
    f.pump_until("the held item", |f| !held_items(f).is_empty());
    assert!(message_by_subject(&f, "waits for the user")
        .delivered_at
        .is_none());
    let keys = String::from_utf8_lossy(&typed(&tee)).into_owned();
    assert!(keys.ends_with("rerun"), "nothing typed after it: {keys:?}");
}

/// Nobody types in a worker's or orchestrator's Claude Code: it starts
/// with prompt suggestions off. Other panes (a person's) keep them.
#[test]
fn orchestrator_claude_panes_start_without_prompt_suggestions() {
    let mut f = Fixture::new("dialog-no-suggestions");
    let (run, root) = f.plan("repo", "yes");
    std::fs::remove_file(root.join("sambl-fake-trust.txt")).unwrap();
    std::fs::write(root.join("sambl-fake-suggestion.txt"), "try this").unwrap();
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: run.clone(),
            pane_id: PaneId("pane-orch".into()),
            profile: AgentProfile {
                allowed_tools: Vec::new(),
                skip_permissions: None,
                permission_mode: None,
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
    let (orchestrator, _) = f.tee("pane-orch");
    let (agent, _) = f.spawn(&run, "pane-person");
    f.pump_until("both fakes up", |f| {
        f.screen(&orchestrator).contains("prompt suggestions")
            && f.screen(&agent).contains("try this")
    });
    let screen = f.screen(&orchestrator);
    assert!(screen.contains("prompt suggestions off"), "{screen}");
    assert!(!screen.contains("try this"), "{screen}");
    assert!(f.screen(&agent).contains("prompt suggestions on"));
}
