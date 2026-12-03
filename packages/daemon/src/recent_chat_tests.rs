//! The recent conversation a keep-awake refresh carries over: which lines
//! of a Claude Code transcript or omp session file are the user's and the
//! agent's, and the block's cap.

use crate::recent_chat::*;
use serde_json::json;

fn user(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
}

fn assistant(texts: &[&str]) -> String {
    let content: Vec<_> = texts
        .iter()
        .map(|text| json!({"type": "text", "text": text}))
        .collect();
    json!({"type": "assistant", "message": {"role": "assistant", "content": content}}).to_string()
}

fn tool_call() -> String {
    json!({"type": "assistant", "message": {"role": "assistant", "content": [
        {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "sambl role save"}}
    ]}})
    .to_string()
}

fn tool_result() -> String {
    json!({"type": "user", "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "t1", "content": "saved version 41"}
    ]}})
    .to_string()
}

fn said(lines: &[ChatLine]) -> Vec<(Speaker, &str)> {
    lines
        .iter()
        .map(|line| (line.speaker, line.text.as_str()))
        .collect()
}

/// A Claude Code transcript (2.1.283 lines): the user's prompts (typed,
/// queued while a turn ran, a brief answer, a phone Chat message) each with
/// the agent's last text of that turn; never the wake brief, messages from
/// plans or the daemon, tool calls and results, meta lines or sidechains.
#[test]
fn claude_transcripts_give_the_users_prompts_and_the_turns_answers() {
    let transcript = [
        user("[Sambl] You are Coordinator (role:coordinator), a standing role ..."),
        assistant(&["Nothing waiting. Saving my state."]),
        user("Release on Fridays only, from now on"),
        tool_call(),
        tool_result(),
        assistant(&["Saving that as a rule.", "Saved: releases go out on Fridays only."]),
        user("[Sambl message message-7] plan_landed from daemon: Plan landed\nrun-4 landed."),
        assistant(&["run-4 landed; nothing to decide."]),
        json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": "and no deploys after 18:00"}}).to_string(),
        assistant(&["Added: no deploys after 18:00."]),
        json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "Caveat: local commands"}}).to_string(),
        user("<command-name>/model</command-name>"),
        json!({"type": "user", "isSidechain": true, "message": {"role": "user", "content": "subagent task"}}).to_string(),
        json!({"type": "assistant", "isSidechain": true, "message": {"role": "assistant", "content": [{"type": "text", "text": "subagent says"}]}}).to_string(),
        user("[Sambl message message-9] message from user: What runs next?\nWhat runs next?\nReply: sambl message send --run role-coordinator-1 --from agent-3 --to \"user\" --body '...'"),
        assistant(&["The booking release, then the Sambl fixes."]),
        user("Answer to your brief Push 2.0.16?: Push [brief-12]"),
        "not json".into(),
    ]
    .join("\n");
    let lines = claude_lines(&transcript);
    assert_eq!(
        said(&lines),
        vec![
            (Speaker::User, "Release on Fridays only, from now on"),
            (Speaker::Agent, "Saved: releases go out on Fridays only."),
            (Speaker::User, "and no deploys after 18:00"),
            (Speaker::Agent, "Added: no deploys after 18:00."),
            (Speaker::User, "What runs next?"),
            (Speaker::Agent, "The booking release, then the Sambl fixes."),
            (
                Speaker::User,
                "Answer to your brief Push 2.0.16?: Push [brief-12]"
            ),
        ]
    );
    let block = recent_block(&lines, RECENT_CHAT_MAX).unwrap();
    assert!(
        block.starts_with("- User: Release on Fridays only"),
        "{block}"
    );
    assert!(block.ends_with("- User: Answer to your brief Push 2.0.16?: Push [brief-12]"));
    assert!(!block.contains("left out"));
}

/// Messages from agents and the daemon, and what the agent said to them,
/// are no conversation with the user: nothing to carry.
#[test]
fn a_conversation_without_the_user_carries_nothing() {
    let transcript = [
        user("[Sambl] You are Coordinator ..."),
        assistant(&["Started."]),
        user("[Sambl message message-3] message from agent-5: Plan ready\nTwo stages."),
        assistant(&["Thanks, noted."]),
        user("[Sambl] 6 messages arrived while you could not take input, oldest first."),
    ]
    .join("\n");
    assert!(claude_lines(&transcript).is_empty());
    assert_eq!(recent_block(&[], RECENT_CHAT_MAX), None);
    assert_eq!(recent_block(&claude_lines(""), RECENT_CHAT_MAX), None);
}

/// An omp session file (version 3): `message` lines by role.
#[test]
fn omp_session_files_give_the_same_exchanges() {
    let message = |role: &str, text: &str| {
        json!({"type": "message", "id": "a", "message": {"role": role, "content": [{"type": "text", "text": text}]}}).to_string()
    };
    let session = [
        json!({"type": "title", "v": 1, "title": ""}).to_string(),
        json!({"type": "session", "version": 3, "id": "01a0dd4e-6dbb-7692-ab7b-5b4e539e6778", "cwd": "C:/r"}).to_string(),
        json!({"type": "model_change", "model": "x"}).to_string(),
        message("user", "[Sambl] You are Coordinator ..."),
        message("assistant", "Started."),
        message("user", "Keep booking first this week"),
        json!({"type": "message", "message": {"role": "assistant", "content": [{"type": "toolCall", "name": "bash"}]}}).to_string(),
        json!({"type": "message", "message": {"role": "toolResult", "content": [{"type": "text", "text": "ok"}]}}).to_string(),
        message("assistant", "Booking stays first this week."),
    ]
    .join("\n");
    assert_eq!(
        said(&omp_lines(&session)),
        vec![
            (Speaker::User, "Keep booking first this week"),
            (Speaker::Agent, "Booking stays first this week."),
        ]
    );
}

/// The block keeps the newest lines that fit the cap, oldest first, says
/// older ones were left out, flattens each line and cuts a long one.
#[test]
fn the_block_keeps_the_newest_lines_within_the_cap() {
    let lines: Vec<ChatLine> = (0..40)
        .map(|index| ChatLine {
            speaker: if index % 2 == 0 {
                Speaker::User
            } else {
                Speaker::Agent
            },
            text: format!("line {index}:\n{}", "words ".repeat(40)),
        })
        .collect();
    let block = recent_block(&lines, RECENT_CHAT_MAX).unwrap();
    assert!(block.len() <= RECENT_CHAT_MAX, "{}", block.len());
    assert!(block.len() > RECENT_CHAT_MAX - 300, "{}", block.len());
    assert!(block.starts_with("(older lines left out)\n- "), "{block}");
    assert!(block.ends_with("words ".repeat(40).trim_end()));
    assert!(block.contains("- You: line 39: words"), "flattened");
    assert!(!block.contains("line 0:"));
    // Oldest first.
    assert!(block.find("line 38:").unwrap() < block.find("line 39:").unwrap());

    let long = [ChatLine {
        speaker: Speaker::Agent,
        text: "é".repeat(5_000),
    }];
    let block = recent_block(&long, RECENT_CHAT_MAX).unwrap();
    assert!(block.len() <= RECENT_CHAT_MAX);
    assert!(block.ends_with('…'));
    let block = recent_block(&long, 100).unwrap();
    assert!(block.len() <= 100, "{}", block.len());
}
