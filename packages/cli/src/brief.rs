//! `sambl brief ask|answer|withdraw|dismiss|restore|escalate|list|permission`
//! and `sambl worker ask`.

use crate::{fail, has_flag, parse_common, rpc_result, take_all, take_flag, take_flag_or_env};
use sambl_harness_claude::permission::{decision_json, Choice, PermissionRequest, Preview};
use sambl_natives::awake::AwakeClock;
use sambl_wire::{
    Brief, BriefBlock, BriefOption, BriefStatus, BRIEF_KIND_PERMISSION, PERMISSION_ALLOW,
    PERMISSION_ALWAYS, PERMISSION_DENY,
};
use std::time::{Duration, Instant};

/// `--wait` stays under agent tool timeouts (about 10 minutes).
const DEFAULT_WAIT_MAX: Duration = Duration::from_secs(9 * 60);
/// One `brief-wait` call; under the HTTP client's 8 s read timeout.
const WAIT_CALL_MS: u64 = 5_000;
const STILL_WAITING: &str = "still waiting; answer will be delivered to your session";

/// "90s", "9m", "1h", "500ms"; a bare number is seconds.
pub(crate) fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let secs = match unit.trim() {
        "" | "s" | "sec" | "secs" => number,
        "ms" => number / 1000.0,
        "m" | "min" | "mins" => number * 60.0,
        "h" | "hr" | "hrs" => number * 3600.0,
        _ => return None,
    };
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs))
}

fn duration_flag(rest: &[String], flag: &str) -> Option<Duration> {
    take_flag(rest, flag, false).map(|value| {
        parse_duration(&value).unwrap_or_else(|| fail(&format!("{flag}: not a duration: {value}")))
    })
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| fail(&format!("read {path}: {e}")))
}

/// A `--attach` file as a block: images by reference, diffs as diffs,
/// anything else as a fenced text block.
fn attachment(path: &str) -> BriefBlock {
    let lower = path.to_ascii_lowercase();
    let absolute = std::path::absolute(path)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string());
    if [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        return BriefBlock::Image {
            artifact: format!("file:///{}", absolute.trim_start_matches('/')),
            alt: Some(path.to_string()),
        };
    }
    let text = read(path);
    if lower.ends_with(".diff") || lower.ends_with(".patch") {
        return BriefBlock::Diff {
            text,
            path: Some(path.to_string()),
        };
    }
    BriefBlock::Markdown {
        text: format!("`{path}`:\n```\n{}\n```", text.trim_end()),
    }
}

/// The `brief-create` params from `ask`'s flags, over a `--file` JSON.
fn ask_params(rest: &[String], kind: Option<&str>) -> serde_json::Value {
    let mut params = match take_flag(rest, "--file", false) {
        Some(path) => serde_json::from_str::<serde_json::Value>(&read(&path))
            .ok()
            .filter(serde_json::Value::is_object)
            .unwrap_or_else(|| fail(&format!("{path}: not a JSON object"))),
        None => serde_json::json!({}),
    };
    let mut blocks: Vec<serde_json::Value> = params
        .get("blocks")
        .and_then(|b| b.as_array().cloned())
        .unwrap_or_default();
    let block = |b: BriefBlock| serde_json::to_value(b).unwrap_or_default();
    if let Some(body) = take_flag(rest, "--body", false) {
        blocks.push(block(BriefBlock::Markdown { text: body }));
    }
    let choices = take_all(rest, "--choice");
    if !choices.is_empty() {
        let recommended = take_flag(rest, "--recommend", false);
        if recommended.as_ref().is_some_and(|r| !choices.contains(r)) {
            fail("--recommend must name one of the --choice options");
        }
        blocks.push(block(BriefBlock::Choice {
            options: choices
                .iter()
                .map(|choice| sambl_wire::BriefOption {
                    id: choice.clone(),
                    label: choice.clone(),
                    description: None,
                })
                .collect(),
            recommended,
        }));
    }
    if has_flag(rest, "--text") {
        blocks.push(block(BriefBlock::TextInput {
            label: String::new(),
            placeholder: None,
            multiline: true,
        }));
    }
    if let Some(path) = take_flag(rest, "--mermaid", false) {
        blocks.push(block(BriefBlock::Mermaid {
            source: read(&path),
        }));
    }
    for path in take_all(rest, "--attach") {
        blocks.push(block(attachment(&path)));
    }
    let set = |params: &mut serde_json::Value, key: &str, value: serde_json::Value| {
        params[key] = value;
    };
    set(&mut params, "kind", "brief-create".into());
    set(
        &mut params,
        "run_id",
        take_flag_or_env(rest, "--run", "SAMBL_RUN_ID", true).into(),
    );
    set(
        &mut params,
        "from",
        take_flag_or_env(rest, "--from", "SAMBL_AGENT_ID", true).into(),
    );
    if let Some(attempt) = take_flag_or_env(rest, "--attempt", "SAMBL_ATTEMPT_ID", false) {
        set(&mut params, "attempt_id", attempt.into());
    }
    if let Some(title) = take_flag(rest, "--title", false) {
        set(&mut params, "title", title.into());
    }
    if params
        .get("title")
        .and_then(|t| t.as_str())
        .is_none_or(|t| t.trim().is_empty())
    {
        fail("brief ask needs --title (or a title in --file)");
    }
    for (flag, key, allowed) in [
        ("--urgency", "urgency", &["blocking", "soon", "fyi"][..]),
        ("--to", "to", &["user", "orchestrator"][..]),
    ] {
        if let Some(value) = take_flag(rest, flag, false) {
            if !allowed.contains(&value.as_str()) {
                fail(&format!("{flag} must be one of {}", allowed.join(", ")));
            }
            set(&mut params, key, value.into());
        }
    }
    if let Some(timeout) = duration_flag(rest, "--timeout") {
        set(&mut params, "timeout_secs", timeout.as_secs().max(1).into());
    }
    if let Some(default) = take_flag(rest, "--default", false) {
        let has_choice = blocks
            .iter()
            .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("choice"));
        let answer = if has_choice {
            serde_json::json!({ "choice": default })
        } else {
            serde_json::json!({ "text": default })
        };
        set(&mut params, "default_answer", answer);
    }
    if has_flag(rest, "--needs-desk") {
        set(&mut params, "needs_desk", true.into());
    }
    // Kinds a person must decide (approval, merge, deploy, migration,
    // credentials, login, permission) always go to the user.
    if let Some(kind) = kind
        .map(str::to_string)
        .or_else(|| take_flag(rest, "--kind", false))
    {
        set(&mut params, "brief_kind", kind.into());
    }
    set(&mut params, "blocks", blocks.into());
    params
}

fn print_resolved(brief: &Brief) {
    match brief.status {
        BriefStatus::Answered => {
            let answer = brief
                .answer
                .as_ref()
                .map(|answer| answer.summary(brief))
                .unwrap_or_default();
            let by = brief
                .answered_by
                .and_then(|by| serde_json::to_value(by).ok())
                .and_then(|by| by.as_str().map(str::to_string))
                .unwrap_or_default();
            println!("{answer}");
            eprintln!("(brief {} answered by {by})", brief.id);
        }
        // Nobody will answer it: the asker reads what to do instead.
        BriefStatus::Dismissed => println!("{}", brief.answer_prompt()),
        status => {
            let status = serde_json::to_value(status).unwrap_or_default();
            println!(
                "brief {} was {}{}",
                brief.id,
                status.as_str().unwrap_or_default(),
                brief
                    .reason
                    .as_deref()
                    .map(|r| format!(": {r}"))
                    .unwrap_or_default()
            );
        }
    }
}

/// Wait for the brief's answer up to `max`; exits 0 either way.
fn wait(common: &crate::Common, brief_id: &str, max: Duration) -> ! {
    let Some(brief) = wait_for(common, brief_id, max) else {
        println!("{STILL_WAITING}");
        std::process::exit(0);
    };
    if common.json {
        println!("{}", serde_json::to_string(&brief).unwrap_or_default());
    } else {
        print_resolved(&brief);
    }
    std::process::exit(0);
}

/// The brief once it is no longer open, or `None` when `max` passed first.
fn wait_for(common: &crate::Common, brief_id: &str, max: Duration) -> Option<Brief> {
    wait_on(&AwakeClock::system(), max, |timeout_ms| {
        let result = rpc_result(
            common,
            serde_json::json!({
                "kind": "brief-wait",
                "brief_id": brief_id,
                "timeout_ms": timeout_ms,
            }),
        );
        serde_json::from_value(result)
            .unwrap_or_else(|e| fail(&format!("bad brief from the daemon: {e}")))
    })
}

/// [`wait_for`] with the look at the brief (`look(timeout_ms)`) and the
/// clock given. `max` is awake time: nobody answers while the PC sleeps
/// (the daemon sleeps too), so a wait under way then does not give up the
/// moment the PC wakes; a permission hook would leave its prompt to the
/// terminal.
fn wait_on(awake: &AwakeClock, max: Duration, mut look: impl FnMut(u64) -> Brief) -> Option<Brief> {
    let deadline = awake.deadline(max);
    loop {
        let left = deadline.remaining();
        let call = Instant::now();
        let brief = look((left.as_millis() as u64).min(WAIT_CALL_MS));
        if !brief.is_open() {
            return Some(brief);
        }
        if deadline.passed() {
            return None;
        }
        // The pipe transport answers at once: don't spin.
        if call.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_secs(1).min(left));
        }
    }
}

/// `sambl brief ask` (and `sambl worker ask`, `kind: question`).
pub(crate) fn ask(common: &crate::Common, rest: &[String], kind: Option<&str>) -> ! {
    let params = ask_params(rest, kind);
    let result = rpc_result(common, params);
    let brief_id = result["brief_id"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| fail(&format!("daemon returned no brief id: {result}")));
    if has_flag(rest, "--wait") {
        eprintln!("brief {brief_id}: waiting for an answer");
        wait(
            common,
            &brief_id,
            duration_flag(rest, "--wait-max").unwrap_or(DEFAULT_WAIT_MAX),
        );
    }
    if common.json {
        println!("{result}");
    } else {
        println!("brief {brief_id}: the answer will be delivered to your session");
    }
    std::process::exit(0);
}

fn brief_id(rest: &[String], verb: &str) -> String {
    take_flag(rest, "--brief", false)
        .or_else(|| rest.get(1).filter(|a| !a.starts_with("--")).cloned())
        .unwrap_or_else(|| fail(&format!("brief {verb} needs <brief-id>")))
}

pub(crate) fn cmd_brief(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let sub = rest.first().map(String::as_str).unwrap_or_else(|| {
        fail("brief needs ask|answer|withdraw|dismiss|restore|escalate|list|permission")
    });
    let done = |result: serde_json::Value, text: String| -> ! {
        if common.json {
            println!("{result}");
        } else {
            println!("{text}");
        }
        std::process::exit(0);
    };
    match sub {
        "ask" => ask(&common, &rest, None),
        "answer" => {
            let id = brief_id(&rest, "answer");
            let mut answer = serde_json::json!({});
            if let Some(choice) = take_flag(&rest, "--choice", false) {
                answer["choice"] = choice.into();
            }
            if let Some(text) = take_flag(&rest, "--text", false) {
                answer["text"] = text.into();
            }
            let checked = take_all(&rest, "--check");
            if !checked.is_empty() {
                answer["checked"] = checked.into();
            }
            if let Some(action) = take_flag(&rest, "--action", false) {
                answer["action"] = action.into();
            }
            let mut params = serde_json::json!({
                "kind": "brief-answer",
                "brief_id": id,
                "answer": answer,
            });
            // An agent (the orchestrator) answers as itself.
            if let Some(agent) = take_flag_or_env(&rest, "--by", "SAMBL_AGENT_ID", false) {
                params["by_id"] = agent.into();
            }
            let result = rpc_result(&common, params);
            done(result, format!("brief {id} answered"))
        }
        "withdraw" => {
            let id = brief_id(&rest, "withdraw");
            let result = rpc_result(
                &common,
                serde_json::json!({
                    "kind": "brief-withdraw",
                    "brief_id": id,
                    "reason": take_flag(&rest, "--reason", false),
                }),
            );
            done(result, format!("brief {id} withdrawn"))
        }
        "dismiss" => {
            let id = brief_id(&rest, "dismiss");
            let result = rpc_result(
                &common,
                serde_json::json!({ "kind": "brief-dismiss", "brief_id": id }),
            );
            done(result, format!("brief {id} dismissed"))
        }
        "restore" => {
            let id = brief_id(&rest, "restore");
            let result = rpc_result(
                &common,
                serde_json::json!({ "kind": "brief-restore", "brief_id": id }),
            );
            done(result, format!("brief {id} is open again"))
        }
        "escalate" => {
            let id = brief_id(&rest, "escalate");
            let result = rpc_result(
                &common,
                serde_json::json!({
                    "kind": "brief-escalate",
                    "brief_id": id,
                    "by": take_flag_or_env(&rest, "--by", "SAMBL_AGENT_ID", false),
                    "note": take_flag(&rest, "--note", false),
                }),
            );
            done(result, format!("brief {id} is with the user now"))
        }
        "list" => list(&common, &rest),
        "permission" => permission(&common, &rest),
        _ => fail(&format!("unknown brief subcommand '{sub}'")),
    }
}

/// Default `--timeout` of `sambl brief permission`.
const PERMISSION_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long past its timeout the hook still waits for the daemon to
/// expire the brief, under the hook's own timeout (60 s past it).
const PERMISSION_WAIT_SLACK: Duration = Duration::from_secs(20);

/// Leave the prompt to Claude Code's terminal: no output, exit 0.
fn defer(why: &str) -> ! {
    eprintln!("sambl: {why}; the permission prompt stays in the terminal");
    std::process::exit(0);
}

/// The `brief-create` params for a permission prompt.
fn permission_params(
    request: &PermissionRequest,
    run: &str,
    agent: &str,
    attempt: Option<&str>,
    timeout: Duration,
) -> serde_json::Value {
    let rules = request.always_rules();
    let mut blocks = vec![BriefBlock::Markdown {
        text: request.detail(),
    }];
    match request.preview() {
        Some(Preview::Diff { text, path }) if !text.is_empty() => blocks.push(BriefBlock::Diff {
            text,
            path: Some(path).filter(|path| !path.is_empty()),
        }),
        Some(Preview::Text(text)) => blocks.push(BriefBlock::Markdown {
            text: format!("```\n{text}\n```"),
        }),
        _ => {}
    }
    let option = |id: &str, label: String, description: Option<String>| BriefOption {
        id: id.into(),
        label,
        description,
    };
    let mut options = vec![option(PERMISSION_ALLOW, "Allow once".into(), None)];
    if !rules.is_empty() {
        options.push(option(
            PERMISSION_ALWAYS,
            "Always allow this rule".into(),
            Some(format!(
                "Adds {} to this session only",
                rules
                    .iter()
                    .map(|rule| format!("`{rule}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        ));
    }
    options.push(option(
        PERMISSION_DENY,
        "Deny".into(),
        Some("The note below goes back to the agent".into()),
    ));
    blocks.push(BriefBlock::Choice {
        options,
        recommended: None,
    });
    blocks.push(BriefBlock::TextInput {
        label: "Note to the agent (with Deny)".into(),
        placeholder: None,
        multiline: false,
    });
    let mut params = serde_json::json!({
        "kind": "brief-create",
        "run_id": run,
        "from": agent,
        "urgency": "blocking",
        "to": "user",
        "title": request.title(),
        "blocks": blocks,
        "answer_spec": "choice",
        "timeout_secs": timeout.as_secs().max(1),
        "brief_kind": BRIEF_KIND_PERMISSION,
        "permission": { "tool": request.tool_name, "rules": rules },
    });
    if let Some(attempt) = attempt {
        params["attempt_id"] = attempt.into();
    }
    params
}

/// The hook's decision for a resolved brief; `None` leaves the prompt to
/// the terminal (expired, withdrawn, or no known choice).
fn permission_decision(brief: &Brief) -> Option<String> {
    if brief.status != BriefStatus::Answered {
        return None;
    }
    let answer = brief.answer.as_ref()?;
    let choice = match answer.choice.as_deref()? {
        PERMISSION_ALLOW => Choice::Allow,
        PERMISSION_ALWAYS => Choice::Always,
        PERMISSION_DENY => Choice::Deny,
        _ => return None,
    };
    let rules = brief
        .permission
        .as_ref()
        .map(|permission| permission.rules.clone())
        .unwrap_or_default();
    Some(decision_json(choice, &rules, answer.text.as_deref()))
}

/// `sambl brief permission [--timeout 10m]`: Claude Code's PermissionRequest
/// hook in Sambl-launched sessions. Reads the hook JSON on stdin, raises a
/// blocking permission brief and prints the decision once it is answered.
/// Anything else (no answer in time, the daemon unreachable, a prompt that
/// is a question itself) prints nothing, which leaves the prompt to the
/// terminal. Never exits 2 (Claude Code would read that as a decision).
fn permission(common: &crate::Common, rest: &[String]) -> ! {
    // Its stderr reaches no one: a notice would be lost.
    crate::no_notices();
    let timeout = duration_flag(rest, "--timeout").unwrap_or(PERMISSION_TIMEOUT);
    let mut stdin = String::new();
    if let Err(error) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut stdin) {
        defer(&format!("read the hook input: {error}"));
    }
    let request = PermissionRequest::parse(&stdin).unwrap_or_else(|error| defer(&error));
    if request.defers_to_terminal() {
        defer(&format!("{} asks in its own dialog", request.tool_name));
    }
    let env = |key: &str| {
        std::env::var(key)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    let (Some(run), Some(agent)) = (env("SAMBL_RUN_ID"), env("SAMBL_AGENT_ID")) else {
        defer("not a Sambl session (no SAMBL_RUN_ID/SAMBL_AGENT_ID)");
    };
    let params = permission_params(
        &request,
        &run,
        &agent,
        env("SAMBL_ATTEMPT_ID").as_deref(),
        timeout,
    );
    let result = rpc_result(common, params);
    let brief_id = result["brief_id"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| defer(&format!("daemon returned no brief id: {result}")));
    eprintln!("sambl: permission brief {brief_id}: waiting for an answer");
    let Some(brief) = wait_for(common, &brief_id, timeout + PERMISSION_WAIT_SLACK) else {
        defer(&format!("brief {brief_id} got no answer in time"));
    };
    match permission_decision(&brief) {
        Some(decision) => {
            println!("{decision}");
            std::process::exit(0);
        }
        None => defer(&format!(
            "brief {brief_id} closed without a decision{}",
            brief
                .reason
                .as_deref()
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default()
        )),
    }
}

/// Open briefs (`--all`: every one), of `--run` when given; `--mine`: only
/// those $SAMBL_AGENT_ID asked ([`asked_by`]).
fn list(common: &crate::Common, rest: &[String]) -> ! {
    let snapshot: sambl_wire::Snapshot = serde_json::from_value(crate::lean_snapshot(common, true))
        .unwrap_or_else(|e| fail(&format!("bad snapshot: {e}")));
    let run = take_flag(rest, "--run", false);
    let all = has_flag(rest, "--all");
    let mine = has_flag(rest, "--mine").then(|| {
        std::env::var("SAMBL_AGENT_ID")
            .ok()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| fail("--mine needs SAMBL_AGENT_ID (run it from an agent's session)"))
    });
    let briefs: Vec<&Brief> = snapshot
        .briefs
        .iter()
        .filter(|brief| all || brief.is_open())
        .filter(|brief| {
            run.as_deref()
                .is_none_or(|run| brief.run_id.as_ref().is_some_and(|id| id.0 == run))
        })
        .filter(|brief| {
            mine.as_deref()
                .is_none_or(|agent| asked_by(brief, agent, &snapshot.agents))
        })
        .collect();
    if briefs.is_empty() && mine.is_some() && !common.json {
        println!("You have no open briefs.");
        std::process::exit(0);
    }
    if common.json {
        println!("{}", serde_json::to_string(&briefs).unwrap_or_default());
        std::process::exit(0);
    }
    if briefs.is_empty() {
        println!("No open briefs.");
    }
    let word = |value: serde_json::Value| value.as_str().unwrap_or_default().to_string();
    for brief in briefs {
        println!(
            "{}  {}  {}  to {}  from {}{}  {}",
            brief.id,
            word(serde_json::to_value(brief.status).unwrap_or_default()),
            word(serde_json::to_value(brief.urgency).unwrap_or_default()),
            word(serde_json::to_value(brief.to).unwrap_or_default()),
            brief.from,
            brief
                .run_id
                .as_ref()
                .map(|run| format!(" ({})", run.0))
                .unwrap_or_default(),
            brief.title.lines().next().unwrap_or_default()
        );
        if let Some(note) = &brief.escalation_note {
            println!("    escalated with a note: {note}");
        }
        let choices = brief.choice_ids();
        if brief.is_open() && !choices.is_empty() {
            println!("    choices: {}", choices.join(" | "));
        }
        for action in &brief.actions {
            println!("    action {}: {}", action.id, action.label);
        }
    }
    std::process::exit(0);
}

/// Whether `agent` asked `brief`: it is the asker, or the brief came from
/// the pane `agent` runs in (a relaunched session gets a new agent id).
/// Daemon items seen as briefs are no agent's to withdraw.
fn asked_by(brief: &Brief, agent: &str, agents: &[sambl_wire::Agent]) -> bool {
    if brief.source != sambl_wire::BriefSource::Journal {
        return false;
    }
    brief.from == agent
        || agents
            .iter()
            .find(|known| known.id.0 == agent)
            .is_some_and(|known| brief.pane_id.as_ref() == Some(&known.pane_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    /// A wait whose call spanned hours of PC sleep goes on after the wake
    /// and gets the answer; awake time past `max` still ends it.
    #[test]
    fn a_brief_wait_counts_awake_time_not_a_sleep() {
        let awake = Arc::new(AtomicU64::new(1_000));
        let clock = {
            let awake = Arc::clone(&awake);
            AwakeClock::fake(move || awake.load(Ordering::SeqCst))
        };
        let open = |status: BriefStatus| Brief {
            status,
            ..Default::default()
        };
        // Awake time frozen while the first call waits: the PC slept
        // through it (each call takes over the anti-spin half second).
        let mut calls = 0;
        let answered = wait_on(&clock, Duration::from_secs(9 * 60), |timeout_ms| {
            calls += 1;
            assert_eq!(timeout_ms, WAIT_CALL_MS);
            std::thread::sleep(Duration::from_millis(600));
            open(if calls < 2 {
                BriefStatus::Open
            } else {
                BriefStatus::Answered
            })
        });
        assert_eq!(
            answered.map(|brief| brief.status),
            Some(BriefStatus::Answered)
        );
        // Nine awake minutes pass: given up.
        let gave_up = wait_on(&clock, Duration::from_secs(9 * 60), |_| {
            awake.fetch_add(9 * 60_000, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(600));
            open(BriefStatus::Open)
        });
        assert!(gave_up.is_none());
    }

    /// Hook JSON -> brief -> decision JSON: the brief offers the three
    /// choices; allow, always and deny print their decision, an expired
    /// brief (timeout) prints none.
    #[test]
    fn permission_hook_round_trip() {
        let request = PermissionRequest::parse(
            r#"{"hook_event_name":"PermissionRequest","cwd":"C:/w","tool_name":"Bash",
            "tool_input":{"command":"git push"},
            "permission_suggestions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"git push:*"}],"behavior":"allow","destination":"localSettings"}]}"#,
        )
        .unwrap();
        let params = permission_params(
            &request,
            "run-1",
            "agent-1",
            Some("attempt-1"),
            Duration::from_secs(600),
        );
        let command: sambl_wire::Command = serde_json::from_value(params).unwrap();
        let sambl_wire::Command::BriefCreate {
            blocks,
            permission,
            timeout_secs,
            brief_kind,
            urgency,
            ..
        } = command
        else {
            panic!("not a brief-create");
        };
        assert_eq!(timeout_secs, Some(600));
        assert_eq!(brief_kind.as_deref(), Some(BRIEF_KIND_PERMISSION));
        assert_eq!(urgency, sambl_wire::BriefUrgency::Blocking);
        let permission = permission.unwrap();
        assert_eq!(permission.rules, vec!["Bash(git push:*)"]);
        let mut brief = Brief {
            id: "brief-1".into(),
            blocks,
            permission: Some(Box::new(permission)),
            kind: Some(BRIEF_KIND_PERMISSION.into()),
            ..Default::default()
        };
        assert_eq!(
            brief.choice_ids(),
            [PERMISSION_ALLOW, PERMISSION_ALWAYS, PERMISSION_DENY]
        );
        let decided = |brief: &mut Brief, choice: &str, text: Option<&str>| {
            brief.status = BriefStatus::Answered;
            brief.answer = Some(sambl_wire::BriefAnswer {
                choice: Some(choice.into()),
                text: text.map(str::to_string),
                ..Default::default()
            });
            let json = permission_decision(brief).unwrap();
            serde_json::from_str::<serde_json::Value>(&json).unwrap()["hookSpecificOutput"]
                ["decision"]
                .clone()
        };
        assert_eq!(
            decided(&mut brief, PERMISSION_ALLOW, None),
            serde_json::json!({"behavior":"allow"})
        );
        assert_eq!(
            decided(&mut brief, PERMISSION_ALWAYS, None)["updatedPermissions"][0]["destination"],
            "session"
        );
        assert_eq!(
            decided(&mut brief, PERMISSION_DENY, Some("not yet"))["behavior"],
            "deny"
        );
        brief.status = BriefStatus::Expired;
        assert_eq!(permission_decision(&brief), None);
    }

    #[test]
    fn durations_parse_with_units() {
        assert_eq!(parse_duration("9m"), Some(Duration::from_secs(540)));
        assert_eq!(parse_duration("90"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_duration("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(parse_duration("soon"), None);
    }

    /// `--mine`: the asker's briefs, and its pane's from before a relaunch;
    /// never another agent's or a daemon item.
    #[test]
    fn mine_is_the_askers_briefs_and_its_panes() {
        let agents = vec![sambl_wire::Agent {
            id: sambl_wire::AgentId("agent-new".into()),
            profile: "claude".into(),
            run_id: sambl_wire::RunId("run-1".into()),
            pane_id: sambl_wire::PaneId("pane-1".into()),
        }];
        let brief = |from: &str, pane: &str, source| Brief {
            from: from.into(),
            pane_id: Some(sambl_wire::PaneId(pane.into())),
            source,
            ..Default::default()
        };
        let journal = sambl_wire::BriefSource::Journal;
        assert!(asked_by(
            &brief("agent-new", "pane-9", journal),
            "agent-new",
            &agents
        ));
        assert!(asked_by(
            &brief("agent-old", "pane-1", journal),
            "agent-new",
            &agents
        ));
        assert!(!asked_by(
            &brief("agent-other", "pane-2", journal),
            "agent-new",
            &agents
        ));
        let item = brief("agent-new", "pane-1", sambl_wire::BriefSource::Attention);
        assert!(!asked_by(&item, "agent-new", &agents));
    }
}
