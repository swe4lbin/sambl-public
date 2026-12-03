//! `sambl decision record|list`: the user's rules, priorities, promises and
//! decisions for the workspace's Coordinator
//! (docs/coordinator-like-orchestrator.md part 2). `record` works from any
//! agent pane (it names its agent from `SAMBL_AGENT_ID`) and from the
//! user's shell; the plan is `--run`, else `$SAMBL_RUN_ID`, else the
//! workspace is `--workspace` or found like `role list` does.

use super::{fail, has_flag, rpc_result, take_flag};

pub(crate) fn cmd_decision(args: &[String]) -> ! {
    let (common, rest) = super::parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("decision needs record or list"));
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    match sub {
        "record" => {
            let kind = take_flag(&rest, "--kind", true).unwrap_or_default();
            if sambl_wire::DecisionKind::parse(&kind).is_none() {
                fail(&format!(
                    "--kind takes rule, priority, promise or decision, not '{kind}'"
                ));
            }
            let text = take_flag(&rest, "--text", true).unwrap_or_default();
            let run = take_flag(&rest, "--run", false).or_else(|| env("SAMBL_RUN_ID"));
            let workspace = match (&run, take_flag(&rest, "--workspace", false)) {
                (_, Some(id)) => Some(id),
                (Some(_), None) => None,
                (None, None) => Some(super::roles::role_workspace(&common, &rest)),
            };
            let recorded = rpc_result(
                &common,
                serde_json::json!({
                    "kind": "decision-record",
                    "decision_kind": kind.trim().to_ascii_lowercase(),
                    "text": text,
                    "quote": take_flag(&rest, "--quote", false),
                    "source": take_flag(&rest, "--source", false),
                    "run_id": run,
                    "workspace_id": workspace,
                    "by": env("SAMBL_AGENT_ID"),
                }),
            );
            if common.json {
                println!("{recorded}");
            } else {
                println!("{}", recorded_line(&recorded));
            }
        }
        "list" => {
            let workspace = if has_flag(&rest, "--all") {
                None
            } else {
                Some(super::roles::role_workspace(&common, &rest))
            };
            let since = take_flag(&rest, "--since", false).map(|since| {
                let age = parse_age(&since).unwrap_or_else(|| {
                    fail(&format!(
                        "--since takes an age like 7d, 12h or 30m, not '{since}'"
                    ))
                });
                now_millis().saturating_sub(age).to_string()
            });
            let list = rpc_result(
                &common,
                serde_json::json!({
                    "kind": "decision-list",
                    "workspace_id": workspace,
                    "since": since,
                }),
            );
            if common.json {
                println!("{list}");
            } else {
                print!("{}", format_list(&list));
            }
        }
        _ => fail(&format!("unknown decision subcommand '{sub}'")),
    }
    std::process::exit(0);
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// "7d", "12h", "30m", "90s" (a bare number is days) in milliseconds.
pub(crate) fn parse_age(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: u64 = number.parse().ok()?;
    let unit_ms = match unit.trim() {
        "" | "d" | "day" | "days" => 86_400_000,
        "h" | "hr" | "hrs" => 3_600_000,
        "m" | "min" | "mins" => 60_000,
        "s" => 1_000,
        _ => return None,
    };
    number.checked_mul(unit_ms)
}

fn text(value: &serde_json::Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// What `record` did, in one line.
pub(crate) fn recorded_line(recorded: &serde_json::Value) -> String {
    if let Some(already) = recorded["already"].as_str() {
        return format!("already recorded as {already}; nothing sent");
    }
    let id = text(&recorded["id"]);
    let mut line = match recorded["message_id"].as_str() {
        Some(message) => format!("{id} recorded, sent to the Coordinator ({message})"),
        None => format!("{id} recorded (the Coordinator's own: journaled, not sent)"),
    };
    if let Some(first) = recorded["adds_to"].as_str() {
        line.push_str(&format!(", as an addendum to {first}"));
    }
    line
}

/// `list` for people: one line per record, oldest first.
pub(crate) fn format_list(list: &serde_json::Value) -> String {
    let records = list.as_array().cloned().unwrap_or_default();
    if records.is_empty() {
        return "No decisions recorded.\n".into();
    }
    let mut out = String::new();
    for record in &records {
        let mut from = vec![text(&record["by"]).to_string()];
        if let Some(source) = record["source"].as_str() {
            from.push(format!("from {source}"));
        }
        if let Some(first) = record["adds_to"].as_str() {
            from.push(format!("adds to {first}"));
        }
        if let Some(run) = record["run_id"].as_str() {
            from.push(format!("in {run}"));
        }
        if record["message_id"].is_null() {
            from.push("not sent".into());
        }
        out.push_str(&format!(
            "{} {} {:<8} {} ({})\n",
            text(&record["id"]),
            super::date_of_millis(text(&record["at"])),
            text(&record["kind"]),
            text(&record["text"]),
            from.join(", ")
        ));
        if let Some(quote) = record["quote"].as_str() {
            out.push_str(&format!("    \"{quote}\"\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_parse() {
        assert_eq!(parse_age("7d"), Some(7 * 86_400_000));
        assert_eq!(parse_age("7"), Some(7 * 86_400_000));
        assert_eq!(parse_age("12h"), Some(12 * 3_600_000));
        assert_eq!(parse_age("30m"), Some(30 * 60_000));
        assert_eq!(parse_age("week"), None);
        assert_eq!(parse_age("7w"), None);
    }

    #[test]
    fn record_lines_say_what_happened() {
        assert_eq!(
            recorded_line(&serde_json::json!({"id": "dec-4", "message_id": "message-5"})),
            "dec-4 recorded, sent to the Coordinator (message-5)"
        );
        assert_eq!(
            recorded_line(
                &serde_json::json!({"id": "dec-6", "message_id": "message-7", "adds_to": "dec-2"})
            ),
            "dec-6 recorded, sent to the Coordinator (message-7), as an addendum to dec-2"
        );
        assert_eq!(
            recorded_line(&serde_json::json!({"id": "dec-8", "message_id": null})),
            "dec-8 recorded (the Coordinator's own: journaled, not sent)"
        );
        assert_eq!(
            recorded_line(&serde_json::json!({"already": "dec-4"})),
            "already recorded as dec-4; nothing sent"
        );
    }

    #[test]
    fn list_lines_name_kind_text_and_origin() {
        let out = format_list(&serde_json::json!([{
            "id": "dec-4", "at": "0", "kind": "rule", "text": "No deploys on Fridays",
            "quote": "never on a Friday", "source": "message-3", "by": "agent-9",
            "run_id": "run-1", "message_id": "message-5"
        }]));
        assert!(out.starts_with("dec-4 1970-01-01 rule     No deploys on Fridays (agent-9, from message-3, in run-1)\n"), "{out}");
        assert!(out.contains("    \"never on a Friday\"\n"));
        assert_eq!(
            format_list(&serde_json::json!([])),
            "No decisions recorded.\n"
        );
    }
}
