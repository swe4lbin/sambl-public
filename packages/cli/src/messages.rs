//! `sambl message send|show|list`: send a message, and read messages back
//! in full (a session gets a long one cut after 1500 characters).

use crate::{fail, parse_common, rpc_result, take_flag, take_flag_or_env, transact, Common};
use sambl_wire::OrchestrationMessage;

/// Characters of a body `message list` shows on a message's line.
const PREVIEW_CHARS: usize = 80;

pub(crate) fn cmd_message(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("message needs send, show or list"));
    match sub {
        "send" => send(&common, &rest),
        "show" => show(&common, &rest),
        "list" => list(&common, &rest),
        _ => fail(&format!("unknown message subcommand '{sub}'")),
    }
}

fn send(common: &Common, rest: &[String]) -> ! {
    let line = transact(
        common,
        serde_json::json!({
            "kind": "message-send",
            "run_id": take_flag_or_env(rest, "--run", "SAMBL_RUN_ID", true),
            "from": take_flag_or_env(rest, "--from", "SAMBL_AGENT_ID", true),
            "to": take_flag(rest, "--to", true),
            "message_type": take_flag(rest, "--type", false).unwrap_or_else(|| "message".into()),
            "subject": take_flag(rest, "--subject", false).unwrap_or_default(),
            "body": take_flag(rest, "--body", true),
            "stage_id": take_flag(rest, "--stage", false),
            "attempt_id": take_flag_or_env(rest, "--attempt", "SAMBL_ATTEMPT_ID", false),
            "urgent": crate::has_flag(rest, "--urgent"),
            "forward_of": take_flag(rest, "--forward", false),
        }),
    );
    // --json keeps printing the whole response, as before.
    if common.json {
        println!("{line}");
        std::process::exit(0);
    }
    let response: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| fail(&format!("bad rpc json: {e}: {line}")));
    if let Some(error) = response.get("error").filter(|error| !error.is_null()) {
        fail(&format!(
            "daemon: {}",
            error["message"]
                .as_str()
                .map_or_else(|| error.to_string(), str::to_string)
        ));
    }
    println!("{}", sent_line(&response["result"]));
    std::process::exit(0);
}

/// What `message send` prints: the message ID and whether it reached its
/// recipient.
fn sent_line(result: &serde_json::Value) -> String {
    let id = result["message_id"].as_str().unwrap_or("message");
    let reason = result["reason"].as_str().unwrap_or_default();
    match result["delivery"].as_str() {
        Some("routed") => format!("routed to Coordinator: {id} ({reason})"),
        Some("held") => format!("held by the loop guard: {id} ({reason}); the user sees it"),
        Some("queued") if result["to"].is_string() => format!(
            "queued for {}: {id} (it wakes with its next batch, or at once with --urgent)",
            result["to"].as_str().unwrap_or_default()
        ),
        Some("delivered") => format!("delivered: {id}"),
        Some("queued") => format!("queued: {id} (typed in once its recipient is ready)"),
        Some("not-running") => format!("queued: recipient not running ({id})"),
        _ => format!("sent: {id}"),
    }
}

fn show(common: &Common, rest: &[String]) -> ! {
    let id = rest
        .iter()
        .skip(1)
        .find(|arg| !arg.starts_with("--"))
        .cloned()
        .or_else(|| take_flag(rest, "--id", false))
        .unwrap_or_else(|| fail("message show needs a message ID"));
    let result = rpc_result(
        common,
        serde_json::json!({ "kind": "message-show", "message_id": id }),
    );
    if common.json {
        println!("{result}");
        std::process::exit(0);
    }
    let message: OrchestrationMessage = serde_json::from_value(result)
        .unwrap_or_else(|e| fail(&format!("bad message from the daemon: {e}")));
    print!("{}", show_text(&message));
    std::process::exit(0);
}

fn list(common: &Common, rest: &[String]) -> ! {
    let limit = take_flag(rest, "--limit", false).map(|limit| {
        limit
            .parse::<u32>()
            .unwrap_or_else(|_| fail(&format!("--limit wants a number, not '{limit}'")))
    });
    let result = rpc_result(
        common,
        serde_json::json!({
            "kind": "message-list",
            "run_id": take_flag_or_env(rest, "--run", "SAMBL_RUN_ID", true),
            "to": take_flag(rest, "--to", false),
            "from": take_flag(rest, "--from", false),
            "stage_id": take_flag(rest, "--stage", false),
            "since": take_flag(rest, "--since", false),
            "limit": limit,
        }),
    );
    if common.json {
        println!("{result}");
        std::process::exit(0);
    }
    let messages: Vec<OrchestrationMessage> = serde_json::from_value(result)
        .unwrap_or_else(|e| fail(&format!("bad messages from the daemon: {e}")));
    if messages.is_empty() {
        println!("No messages.");
    }
    for message in &messages {
        println!("{}", list_line(message));
    }
    std::process::exit(0);
}

/// `message show`: every field, then the whole body.
fn show_text(message: &OrchestrationMessage) -> String {
    let mut out = format!(
        "{}  {}  {}\nfrom: {}\nto: {}\n",
        message.id,
        message.message_type,
        time_of_millis(&message.created_at),
        message.from,
        message.to
    );
    if let Some(stage) = &message.stage_id {
        out.push_str(&format!("stage: {}\n", stage.0));
    }
    if let Some(attempt) = &message.attempt_id {
        out.push_str(&format!("attempt: {attempt}\n"));
    }
    let state = match (
        &message.delivered_at,
        &message.undeliverable,
        &message.queued_for,
    ) {
        (Some(at), _, _) => format!("delivered {}", time_of_millis(at)),
        (None, Some(reason), _) => format!("undeliverable: {reason}"),
        (None, None, Some(pane)) => format!("queued for {}", pane.0),
        // Nothing is typed anywhere for the user: Chat shows it at once.
        (None, None, None) if message.to == "user" => "to the user (shown in Chat)".into(),
        (None, None, None) => "not delivered".into(),
    };
    out.push_str(&format!("state: {state}\n"));
    if let Some(route) = &message.route {
        if let Some(meant) = &route.routed_from {
            let mut line = format!("routed: was for {meant}");
            if let Some(reason) = &route.reason {
                line.push_str(&format!(" ({reason})"));
            }
            if let Some(original) = &route.original {
                line.push_str(&format!(", from {original}"));
            }
            out.push_str(&format!("{line}\n"));
        }
        let mut flags = Vec::new();
        if route.urgent {
            flags.push("urgent".to_string());
        }
        if route.hops > 0 {
            let plural = if route.hops == 1 { "" } else { "s" };
            flags.push(format!("{} hop{plural}", route.hops));
        }
        if !flags.is_empty() {
            out.push_str(&format!("route: {}\n", flags.join(", ")));
        }
    }
    if !message.subject.trim().is_empty() {
        out.push_str(&format!("subject: {}\n", message.subject.trim()));
    }
    out.push('\n');
    out.push_str(message.body.trim_end());
    out.push('\n');
    out
}

/// `message list`: one line per message, its ID first, then a preview.
fn list_line(message: &OrchestrationMessage) -> String {
    let text = if message.subject.trim().is_empty() {
        message.body.as_str()
    } else {
        message.subject.as_str()
    };
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut preview: String = flat.chars().take(PREVIEW_CHARS).collect();
    if preview.len() < flat.len() {
        preview.push('…');
    }
    format!(
        "{}  {}  {} -> {}  {}  {}",
        message.id,
        time_of_millis(&message.created_at),
        message.from,
        message.to,
        message.message_type,
        preview
    )
}

/// `YYYY-MM-DD HH:MM UTC` of an epoch-milliseconds string; anything else
/// as it is.
fn time_of_millis(millis: &str) -> String {
    let Ok(ms) = millis.parse::<u64>() else {
        return millis.to_string();
    };
    let minutes = ms / 60_000 % (24 * 60);
    format!(
        "{} {:02}:{:02} UTC",
        crate::date_of_millis(millis),
        minutes / 60,
        minutes % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_wire::{PaneId, RunId, StageId};

    fn message() -> OrchestrationMessage {
        OrchestrationMessage {
            id: "message-7".into(),
            run_id: RunId("run-1".into()),
            from: "agent-2".into(),
            to: "stage-3".into(),
            message_type: "message".into(),
            subject: String::new(),
            body: "First line\nsecond line".into(),
            stage_id: Some(StageId("stage-3".into())),
            attempt_id: Some("attempt-4".into()),
            created_at: "1790000000000".into(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        }
    }

    #[test]
    fn show_prints_every_field_and_the_whole_body() {
        let mut long = message();
        long.subject = "Fix the build".into();
        long.body = format!("{}\nthe end", "x".repeat(3000));
        long.delivered_at = Some("1790000060000".into());
        let text = show_text(&long);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "message-7  message  2026-09-21 14:13 UTC");
        assert_eq!(lines[1], "from: agent-2");
        assert_eq!(lines[2], "to: stage-3");
        assert_eq!(lines[3], "stage: stage-3");
        assert_eq!(lines[4], "attempt: attempt-4");
        assert_eq!(lines[5], "state: delivered 2026-09-21 14:14 UTC");
        assert_eq!(lines[6], "subject: Fix the build");
        assert_eq!(lines[7], "");
        assert_eq!(lines[8].len(), 3000, "the body is never cut");
        assert_eq!(lines[9], "the end");

        let mut queued = message();
        queued.stage_id = None;
        queued.attempt_id = None;
        queued.queued_for = Some(PaneId("pane-5".into()));
        let text = show_text(&queued);
        assert!(
            !text.contains("stage:") && !text.contains("attempt:"),
            "{text}"
        );
        assert!(!text.contains("subject:"), "{text}");
        assert!(text.contains("state: queued for pane-5\n"), "{text}");
        assert!(text.ends_with("\nFirst line\nsecond line\n"), "{text}");
        assert!(show_text(&message()).contains("state: not delivered\n"));
        let mut to_user = message();
        to_user.to = "user".into();
        let text = show_text(&to_user);
        assert!(
            text.contains("state: to the user (shown in Chat)\n"),
            "{text}"
        );
        assert!(!text.contains("not delivered"), "{text}");
        let mut archived = message();
        archived.queued_for = Some(PaneId("pane-5".into()));
        archived.undeliverable = Some("recipient finished (attempt-4 succeeded)".into());
        let text = show_text(&archived);
        assert!(
            text.contains("state: undeliverable: recipient finished (attempt-4 succeeded)\n"),
            "{text}"
        );
    }

    #[test]
    fn list_lines_start_with_the_id_and_preview_one_line() {
        assert_eq!(
            list_line(&message()),
            "message-7  2026-09-21 14:13 UTC  agent-2 -> stage-3  message  First line second line"
        );
        let mut long = message();
        long.body = "word ".repeat(40);
        let line = list_line(&long);
        assert!(line.ends_with('…'), "{line}");
        let preview = line.rsplit("  ").next().unwrap();
        assert_eq!(preview.chars().count(), PREVIEW_CHARS + 1, "{line}");
        let mut titled = message();
        titled.subject = "Your stage spec was updated".into();
        assert!(list_line(&titled).ends_with("  Your stage spec was updated"));
    }

    #[test]
    fn send_says_whether_the_message_reached_anyone() {
        let line = |delivery: &str| {
            sent_line(&serde_json::json!({"message_id": "message-9", "delivery": delivery}))
        };
        assert_eq!(line("delivered"), "delivered: message-9");
        assert_eq!(
            line("not-running"),
            "queued: recipient not running (message-9)"
        );
        assert!(line("queued").starts_with("queued: message-9"));
        assert_eq!(line("journaled"), "sent: message-9");
        let routed = sent_line(&serde_json::json!({
            "message_id": "message-9",
            "delivery": "routed",
            "reason": "no agent agent-3 exists in any plan",
        }));
        assert_eq!(
            routed,
            "routed to Coordinator: message-9 (no agent agent-3 exists in any plan)"
        );
        let held = sent_line(&serde_json::json!({"message_id": "message-9", "delivery": "held"}));
        assert!(
            held.starts_with("held by the loop guard: message-9"),
            "{held}"
        );
        let role = sent_line(&serde_json::json!({
            "message_id": "message-9",
            "delivery": "queued",
            "to": "role:coordinator",
        }));
        assert!(
            role.starts_with("queued for role:coordinator: message-9"),
            "{role}"
        );
    }

    #[test]
    fn show_names_where_a_routed_message_was_meant_to_go() {
        let mut routed = message();
        routed.to = "role:coordinator".into();
        routed.route = Some(sambl_wire::MessageRoute {
            urgent: true,
            hops: 2,
            original: Some("message-6".into()),
            routed_from: Some("agent-9".into()),
            reason: Some("no agent agent-9 exists in any plan".into()),
        });
        let text = show_text(&routed);
        assert!(
            text.contains(
                "routed: was for agent-9 (no agent agent-9 exists in any plan), from message-6"
            ),
            "{text}"
        );
        assert!(text.contains("route: urgent, 2 hops"), "{text}");
    }

    #[test]
    fn times_are_utc_minutes() {
        assert_eq!(time_of_millis("0"), "1970-01-01 00:00 UTC");
        assert_eq!(time_of_millis("not a time"), "not a time");
    }
}
