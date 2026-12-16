//! `sambl check`: test commands the daemon runs itself (`sambl_wire::Check`).
//! `check run` starts one for the caller's attempt and blocks, printing a
//! line when a command starts and a heartbeat line every minute, until it
//! ends; the agent never sleep-polls. `status`, `log`, `cancel`, `rerun`
//! and `fix` read and steer checks.

use super::{fail, has_flag, rpc_result, take_flag, take_flag_or_env, transact, Common};
use std::time::{Duration, Instant};

/// How often a waiting CLI asks the daemon.
const POLL: Duration = Duration::from_secs(1);

/// How often a waiting CLI prints that the check still runs (and tells the
/// daemon its worker is alive).
const HEARTBEAT: Duration = Duration::from_secs(60);

pub(crate) const CHECK_USAGE: &[&str] = &[
    "  sambl check run [--level <hotfix|change-only|affected|full>] [--final] [--commands '<cmd>']... [--timeout <secs>] [--no-output-minutes <m>] [--command-limit-minutes <m>] [--where auto|local|remote] [--no-reuse] [--no-wait] [--run <id>] [--attempt <id>] [--agent <id>] [common]  (from a worker: Sambl runs the level's test commands from the workspace's test-commands knowledge (default: your stage's level), the final verification's with --final, or the ones you give, one after another in your checkout, as a daemon job outside your session: memory-capped, killed at the time limit (the level's budget times the over-budget multiple). Each command is also stopped once it printed nothing for the no-output limit (testing setting no_output_minutes, default 20) or ran for the command limit (command_limit_minutes, default off); --no-output-minutes and --command-limit-minutes (0 = off) set them for the --commands given, and a command's own leading [sambl no-output=<m> command-limit=<m>] beats both. Checks of all plans take turns (one at a time by default, setting max_heavy_jobs; the check host has its own slots): one started while the slot is taken is queued, printing who holds it; a started one keeps its slot until its last command, and when its next command runs in the other place (here or on the check host) it queues there ahead of checks that have not started; its time limit runs only while it runs. Blocks, printing progress, until it ends; exit 0 = pass, 1 = anything else. Running it again with the same commands while it runs attaches to it. A command an earlier check of the workspace (any plan, here or on the check host) passed at the same trees, the same test-commands version and the same or a higher level is not run: its step reads \"unchanged since check-N (passed at <level>, <when>)\", and a check none of whose commands run takes no slot. The trees are your checkout's as it is, uncommitted and untracked files included; a command at the workspace root reads every repo's. --no-reuse runs every command. --where, when the workspace uses the check host (sambl check-host): auto (default) runs its commands there and here when it cannot be reached, local runs every command here, remote runs every command there or fails before running it, naming the command and why (the host cannot be reached, the command is on the workspace's local-only list: sambl workspace check-host show, or the workspace uses no check host) and never runs one here; the result names the host each command ran on. Each command gets SAMBL_CHECK_ID, VERIFY_OUT (an output folder of its own) and, per repo, SAMBL_BASE_<REPO> (its workspace-relative path in upper case, other characters as _: acme-booking -> SAMBL_BASE_ACME_BOOKING): the merge-base of the checked commit and the plan's base branch, so `git diff $SAMBL_BASE_<REPO>..HEAD` lists the plan's changes here and on the check host alike; also as SAMBL_BASE with a single repo or a command of one repo; unset, not empty, when no base is known)",
    "  sambl check status [--check <id>] [--run <id>] [--wait] [--json] [common]  (a check with its progress; default: your attempt's newest; --wait blocks until it ends)",
    "  sambl check log [--check <id>] [--bytes <n>] [--follow] [common]  (the check's log: its last n bytes (default 64 KiB); --follow prints it as it grows until the check ends)",
    "  sambl check cancel --check <id> [common]  (stop a running check: its commands' process trees are killed)",
    "  sambl check rerun --check <id> [--full] [common]  (run a Verify plan or after-landing check again, a passed Verify plan too; a worker reruns its own with check run. A Verify plan run after a pass skips the commands of repos whose tree that pass tested (incremental; off with plan testing --final-verification-scope full); --full runs every command, and the stage stays full until a full run passes)",
    "  sambl check fix --check <id> --target this-plan|new-plan [common]  (after a failed check after landing: propose the fix stage in the landed plan (land again once done) or in a new plan, as the user chose)",
];

/// `2 min 5 s` from milliseconds.
pub(crate) fn human_ms(ms: u64) -> String {
    let secs = ms / 1000;
    match (secs / 60, secs % 60) {
        (0, secs) => format!("{secs} s"),
        (min, 0) => format!("{min} min"),
        (min, secs) => format!("{min} min {secs} s"),
    }
}

/// `[check-7 2/3] cargo test -p x`: printed when a command starts.
pub(crate) fn step_line(check_id: &str, progress: &serde_json::Value) -> String {
    let step = progress["step"].as_u64().unwrap_or(0) + 1;
    let steps = progress["steps"].as_u64().unwrap_or(0);
    format!(
        "[{check_id} {step}/{steps}] {}",
        progress["command"].as_str().unwrap_or("")
    )
}

/// `[check-7] still running: 2/3 for 1 min 5 s (4 min in); last line: ...`.
pub(crate) fn heartbeat_line(check_id: &str, progress: &serde_json::Value) -> String {
    let step = progress["step"].as_u64().unwrap_or(0) + 1;
    let steps = progress["steps"].as_u64().unwrap_or(0);
    let mut line = format!(
        "[{check_id}] still running: {step}/{steps} for {} ({} in)",
        human_ms(progress["step_elapsed_ms"].as_u64().unwrap_or(0)),
        human_ms(progress["elapsed_ms"].as_u64().unwrap_or(0)),
    );
    let last = progress["last_line"].as_str().unwrap_or("").trim();
    if !last.is_empty() {
        let last: String = last.chars().take(160).collect();
        line.push_str(&format!("; last line: {last}"));
    }
    line
}

/// `[check-8] queued: the heavy-job slot of this PC (max_heavy_jobs 1) is
/// in use (...)`: printed while a check waits for a slot; `None` once it
/// runs.
/// A check waiting for its check host (`Check::host_wait`): the host, why
/// it cannot be used, how long it has been down and how often it is probed.
pub(crate) fn queued_line(check_id: &str, check: &serde_json::Value) -> Option<String> {
    let holder = check["waiting_for"].as_str()?;
    let wait = &check["host_wait"];
    if let Some(host) = wait["host"].as_str() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis() as u64)
            .unwrap_or(0);
        let down = wait["down_since"]
            .as_str()
            .and_then(|ms| ms.parse::<u64>().ok())
            .map(|ms| {
                format!(
                    ", down for {}",
                    human_ms(now.saturating_sub(ms) / 60_000 * 60_000)
                )
            })
            .unwrap_or_default();
        return Some(format!(
            "[{check_id}] queued: waiting for the check host {host}: {}{down}; probing it every {}. The host's fallback is wait: this check runs there once it answers, never on this PC, and its time limit runs only while it runs (sambl check cancel stops it).",
            wait["reason"].as_str().unwrap_or("it cannot be used"),
            human_ms(wait["probe_every_secs"].as_u64().unwrap_or(120) * 1000)
        ));
    }
    // Memory, not a slot: the reason says when it starts.
    if holder.starts_with(MEMORY_WAIT) {
        return Some(format!(
            "[{check_id}] queued: {}. Its time limit runs only while it runs.",
            holder.trim_end_matches('.')
        ));
    }
    Some(format!(
        "[{check_id}] queued: {holder}. Checks take turns: a started check keeps its slot until its last command; this one starts by itself when a slot is free, and its time limit runs only while it runs."
    ))
}

/// How the daemon's memory waits start (`Check::waiting_for`).
const MEMORY_WAIT: &str = "waiting: memory";

/// Where a check of a workspace with a check host ran (`Check::remote`):
/// `host: <host>`, and why steps placed there ran here instead (or, with
/// --where remote, why the check failed without running them here); why a
/// check of light commands takes no heavy-job slot (`Check::no_slot`).
pub(crate) fn remote_lines(check: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(why) = check["no_slot"].as_str() {
        out.push(format!("light: {why}"));
    }
    if let Some(host) = check["remote"]["host"].as_str() {
        out.push(format!("host: {host}"));
        match check["remote"]["fallback"].as_str() {
            // A refused --where remote check: nothing ran here.
            Some(fallback) if fallback.starts_with("--where remote: ") => {
                out.push(format!("not run: {fallback}"))
            }
            Some(fallback) => out.push(format!("ran here instead: {fallback}")),
            None => {}
        }
    }
    out
}

/// `check run --where`: check-start's `place`; `None` = auto (left out).
pub(crate) fn parse_where(text: &str) -> Result<Option<&'static str>, String> {
    match text {
        "auto" => Ok(None),
        "local" => Ok(Some("local")),
        "remote" => Ok(Some("remote")),
        _ => Err(format!("bad --where '{text}'; use auto, local or remote")),
    }
}

/// What a finished check prints: how it ended, where, each command, what
/// was left out, the memory hit, the last lines and the log.
pub(crate) fn format_result(check: &serde_json::Value) -> String {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    let status = text(&check["status"]);
    let mut out = vec![format!(
        "{} {}{}",
        text(&check["id"]),
        status,
        check["duration_ms"]
            .as_u64()
            .map(|ms| format!(" after {}", human_ms(ms)))
            .unwrap_or_default()
    )];
    out.extend(remote_lines(check));
    let results = check["results"].as_array().cloned().unwrap_or_default();
    for (index, step) in check["commands"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let result = results
            .iter()
            .find(|result| result["index"].as_u64() == Some(index as u64));
        let state = match result {
            Some(result) => {
                let mut state = format!(
                    "{} in {}",
                    text(&result["status"]),
                    human_ms(result["duration_ms"].as_u64().unwrap_or(0))
                );
                if let Some(host) = result["host"].as_str() {
                    state.push_str(&format!(" on {host}"));
                }
                if let Some(detail) = result["detail"].as_str() {
                    state.push_str(&format!(", {detail}"));
                }
                state
            }
            None => "not run".into(),
        };
        let kind = match step["kind"].as_str() {
            Some("setup") => "setup: ",
            Some("merge") => "merge: ",
            _ => "",
        };
        out.push(format!("  {kind}{}: {state}", text(&step["command"])));
    }
    for skipped in check["skipped"].as_array().cloned().unwrap_or_default() {
        out.push(format!("  not run: {}", text(&skipped)));
    }
    if let Some(hit) = check["memory_limit_hit"].as_str() {
        out.push(format!("Memory: {hit}"));
    }
    if let Some(changes) = check["checkout_changes"].as_str() {
        out.push(format!("Checkout: {changes}"));
    }
    if status != "pass" {
        if let Some(lines) = check["last_lines"]
            .as_str()
            .filter(|lines| !lines.is_empty())
        {
            out.push("Last lines:".into());
            out.extend(lines.lines().map(|line| format!("  {line}")));
        }
    }
    out.push(format!("Log: {}", text(&check["log_path"])));
    out.join("\n")
}

/// One RPC's result, or the daemon's refusal.
pub(crate) fn try_rpc(
    common: &Common,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let line = transact(common, params);
    let mut response: serde_json::Value =
        serde_json::from_str(&line).map_err(|error| format!("bad rpc json: {error}: {line}"))?;
    if let Some(error) = response.get("error").filter(|error| !error.is_null()) {
        return Err(error["message"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| error.to_string()));
    }
    Ok(response["result"].take())
}

/// Block until check `id` ends, printing progress; the final record.
fn wait(common: &Common, id: &str, heartbeat: Option<&serde_json::Value>) -> serde_json::Value {
    let mut shown_step: Option<u64> = None;
    let mut shown_queue: Option<String> = None;
    let mut last_beat = Instant::now();
    loop {
        let status = rpc_result(
            common,
            serde_json::json!({"kind": "check-status", "check_id": id}),
        );
        let progress = &status["progress"];
        if progress.is_null() || status["check"]["status"] != "running" {
            return status["check"].clone();
        }
        let queued = queued_line(id, &status["check"]);
        // Printed again when what it waits for changes (not as a host's
        // down time grows).
        let waiting_for = status["check"]["waiting_for"].as_str().map(str::to_string);
        if queued.is_some() && waiting_for != shown_queue && !common.json {
            println!("{}", queued.as_deref().unwrap_or_default());
        }
        shown_queue = waiting_for;
        let step = progress["step"].as_u64();
        if queued.is_none() && step != shown_step && progress["command"].is_string() {
            shown_step = step;
            if !common.json {
                println!("{}", step_line(id, progress));
            }
        }
        if last_beat.elapsed() >= HEARTBEAT {
            last_beat = Instant::now();
            if !common.json {
                match &queued {
                    Some(_) => println!(
                        "[{id}] still queued for {} ({} in)",
                        if status["check"]["host_wait"].is_object() {
                            "the check host"
                        } else if shown_queue
                            .as_deref()
                            .is_some_and(|why| why.starts_with(MEMORY_WAIT))
                        {
                            "memory"
                        } else {
                            "a heavy-job slot"
                        },
                        human_ms(progress["elapsed_ms"].as_u64().unwrap_or(0))
                    ),
                    None => println!("{}", heartbeat_line(id, progress)),
                }
            }
            // The worker waiting here is alive.
            if let Some(heartbeat) = heartbeat {
                let _ = try_rpc(common, heartbeat.clone());
            }
        }
        std::thread::sleep(POLL);
    }
}

/// Print a finished check and exit: 0 when it passed.
fn finish(common: &Common, check: &serde_json::Value) -> ! {
    if common.json {
        println!("{check}");
    } else {
        println!("{}", format_result(check));
    }
    std::process::exit(if check["status"] == "pass" { 0 } else { 1 });
}

/// The worker identity a heartbeat needs, when the caller has one.
fn heartbeat_params() -> Option<serde_json::Value> {
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    Some(serde_json::json!({
        "kind": "worker-heartbeat",
        "run_id": env("SAMBL_RUN_ID")?,
        "attempt_id": env("SAMBL_ATTEMPT_ID")?,
        "agent_id": env("SAMBL_AGENT_ID")?,
        "heartbeat_at": "check",
    }))
}

/// Every value of a repeatable `--flag value`.
fn all_values(rest: &[String], flag: &str) -> Vec<String> {
    rest.windows(2)
        .filter(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
        .collect()
}

pub(crate) fn cmd_check(args: &[String]) -> ! {
    let (common, rest) = super::parse_common(args);
    let sub = rest.first().map(String::as_str).unwrap_or_else(|| {
        fail("check needs run|status|log|cancel|rerun|fix");
    });
    match sub {
        "run" => cmd_check_run(&common, &rest),
        "status" => cmd_check_status(&common, &rest),
        "log" => cmd_check_log(&common, &rest),
        "cancel" => {
            let id = take_flag(&rest, "--check", true).unwrap_or_default();
            rpc_result(
                &common,
                serde_json::json!({
                    "kind": "check-cancel",
                    "check_id": id,
                    "by": super::testing::issuing_agent(),
                }),
            );
            println!("{id}: cancelling; its commands are being stopped");
            std::process::exit(0);
        }
        "rerun" => {
            let id = take_flag(&rest, "--check", true).unwrap_or_default();
            let full = has_flag(&rest, "--full");
            rpc_result(
                &common,
                serde_json::json!({"kind": "check-rerun", "check_id": id, "full": full}),
            );
            println!(
                "{id}: running again{} (see `sambl check status --run <plan>`)",
                if full { ", every command" } else { "" }
            );
            std::process::exit(0);
        }
        "fix" => {
            let id = take_flag(&rest, "--check", true).unwrap_or_default();
            let target = take_flag(&rest, "--target", true).unwrap_or_default();
            if !["this-plan", "new-plan"].contains(&target.as_str()) {
                fail("--target is this-plan or new-plan");
            }
            let result = rpc_result(
                &common,
                serde_json::json!({"kind": "check-propose-fix", "check_id": id, "target": target}),
            );
            if common.json {
                println!("{result}");
            } else {
                println!(
                    "proposed fix stage {} in plan {}; accept it to start it",
                    result["stage_id"].as_str().unwrap_or_default(),
                    result["run_id"].as_str().unwrap_or_default()
                );
            }
            std::process::exit(0);
        }
        _ => fail(&format!("unknown check subcommand '{sub}'")),
    }
}

/// `check run --no-output-minutes/--command-limit-minutes`: the own limits
/// of its `--commands` (0 = off), checked here as the daemon checks them.
fn command_limits(rest: &[String]) -> Result<sambl_wire::CommandLimits, String> {
    let minutes = |flag: &str| -> Result<Option<u32>, String> {
        match take_flag(rest, flag, false) {
            Some(value) => value
                .trim()
                .parse()
                .map(Some)
                .map_err(|_| format!("bad {flag} '{value}'; whole minutes, 0 = off")),
            None if has_flag(rest, flag) => Err(format!("needs '{flag} <minutes>'")),
            None => Ok(None),
        }
    };
    let limits = sambl_wire::CommandLimits {
        no_output_minutes: minutes("--no-output-minutes")?,
        command_limit_minutes: minutes("--command-limit-minutes")?,
    };
    limits.validate()?;
    if !limits.is_unset() && !has_flag(rest, "--commands") {
        return Err("--no-output-minutes and --command-limit-minutes apply to --commands".into());
    }
    Ok(limits)
}

fn cmd_check_run(common: &Common, rest: &[String]) -> ! {
    let run_id = take_flag_or_env(rest, "--run", "SAMBL_RUN_ID", true);
    let attempt_id = take_flag_or_env(rest, "--attempt", "SAMBL_ATTEMPT_ID", true);
    let agent_id = take_flag_or_env(rest, "--agent", "SAMBL_AGENT_ID", true);
    let level = take_flag(rest, "--level", false).map(|level| {
        sambl_wire::TestLevel::parse(&level)
            .unwrap_or_else(|| {
                fail(&format!(
                    "bad --level '{level}'; use hotfix, change-only, affected or full"
                ))
            })
            .as_str()
    });
    let place = take_flag(rest, "--where", false)
        .and_then(|text| parse_where(&text).unwrap_or_else(|error| fail(&error)));
    let timeout = take_flag(rest, "--timeout", false).map(|secs| {
        secs.parse::<u64>()
            .unwrap_or_else(|_| fail(&format!("bad --timeout '{secs}'; seconds")))
    });
    let limits = command_limits(rest).unwrap_or_else(|error| fail(&error));
    let mut params = serde_json::json!({
        "kind": "check-start",
        "run_id": run_id,
        "attempt_id": attempt_id,
        "agent_id": agent_id,
        "commands": all_values(rest, "--commands"),
        "final_verification": has_flag(rest, "--final"),
    });
    if let Some(level) = level {
        params["level"] = level.into();
    }
    if let Some(timeout) = timeout {
        params["timeout_secs"] = timeout.into();
    }
    if let Some(place) = place {
        params["place"] = place.into();
    }
    if !limits.is_unset() {
        params["limits"] = serde_json::to_value(limits).unwrap();
    }
    if has_flag(rest, "--no-reuse") {
        params["no_reuse"] = true.into();
    }
    let started = try_rpc(common, params).unwrap_or_else(|error| fail(&format!("daemon: {error}")));
    let id = started["check_id"].as_str().unwrap_or_default().to_string();
    let status = rpc_result(
        common,
        serde_json::json!({"kind": "check-status", "check_id": id}),
    );
    let check = &status["check"];
    if !common.json {
        let steps = check["commands"].as_array().map_or(0, Vec::len);
        let limit = check["timeout_secs"].as_u64().unwrap_or(0) * 1000;
        println!(
            "{} {id}: {steps} commands, time limit {}. Log: {}",
            if started["attached"] == true {
                "Attached to the running check"
            } else {
                "Started check"
            },
            human_ms(limit),
            check["log_path"].as_str().unwrap_or_default()
        );
        for line in remote_lines(check) {
            println!("  {line}");
        }
        for skipped in check["skipped"].as_array().cloned().unwrap_or_default() {
            println!("  not run: {}", skipped.as_str().unwrap_or_default());
        }
        for line in reused_lines(check) {
            println!("  {line}");
        }
        // Waiting, the queue line comes from `wait`.
        if let Some(line) = queued_line(&id, check).filter(|_| has_flag(rest, "--no-wait")) {
            println!("{line}");
        }
    }
    if has_flag(rest, "--no-wait") {
        if common.json {
            println!("{check}");
        }
        std::process::exit(0);
    }
    let done = wait(common, &id, heartbeat_params().as_ref());
    finish(common, &done)
}

/// The commands of `check` an earlier pass stands for: "not run, unchanged
/// since check-12: `cargo test`".
fn reused_lines(check: &serde_json::Value) -> Vec<String> {
    check["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|step| step["kind"].as_str().is_none_or(|kind| kind == "test"))
        .filter_map(|step| {
            let since = step["unchanged_since"].as_str()?;
            Some(format!(
                "not run, unchanged since {since}: `{}`",
                step["command"].as_str().unwrap_or_default()
            ))
        })
        .collect()
}

fn cmd_check_status(common: &Common, rest: &[String]) -> ! {
    let mut params = serde_json::json!({"kind": "check-status"});
    match take_flag(rest, "--check", false) {
        Some(id) => params["check_id"] = id.into(),
        None => match take_flag(rest, "--run", false) {
            Some(run) => params["run_id"] = run.into(),
            None => match std::env::var("SAMBL_ATTEMPT_ID")
                .ok()
                .filter(|id| !id.trim().is_empty())
            {
                Some(attempt) => params["attempt_id"] = attempt.into(),
                None => fail("needs '--check <id>', '--run <id>' or $SAMBL_ATTEMPT_ID"),
            },
        },
    }
    let status = rpc_result(common, params);
    let id = status["check"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if has_flag(rest, "--wait") && !status["progress"].is_null() {
        let done = wait(common, &id, heartbeat_params().as_ref());
        finish(common, &done);
    }
    if common.json {
        println!("{status}");
    } else if status["progress"].is_null() {
        println!("{}", format_result(&status["check"]));
    } else if let Some(line) = queued_line(&id, &status["check"]) {
        println!("{id} queued");
        for line in remote_lines(&status["check"]) {
            println!("{line}");
        }
        println!("{line}");
        println!(
            "Log: {}",
            status["check"]["log_path"].as_str().unwrap_or_default()
        );
    } else {
        println!("{id} running");
        for line in remote_lines(&status["check"]) {
            println!("{line}");
        }
        println!("{}", step_line(&id, &status["progress"]));
        println!("{}", heartbeat_line(&id, &status["progress"]));
        println!(
            "Log: {}",
            status["check"]["log_path"].as_str().unwrap_or_default()
        );
    }
    std::process::exit(0);
}

fn cmd_check_log(common: &Common, rest: &[String]) -> ! {
    let id = match take_flag(rest, "--check", false) {
        Some(id) => id,
        None => {
            let attempt = std::env::var("SAMBL_ATTEMPT_ID")
                .ok()
                .filter(|id| !id.trim().is_empty())
                .unwrap_or_else(|| fail("needs '--check <id>' or $SAMBL_ATTEMPT_ID"));
            let status = rpc_result(
                common,
                serde_json::json!({"kind": "check-status", "attempt_id": attempt}),
            );
            status["check"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        }
    };
    let bytes = take_flag(rest, "--bytes", false).map(|bytes| {
        bytes
            .parse::<u64>()
            .unwrap_or_else(|_| fail(&format!("bad --bytes '{bytes}'")))
    });
    let mut params = serde_json::json!({"kind": "check-log", "check_id": id});
    if let Some(bytes) = bytes {
        params["max_bytes"] = bytes.into();
    }
    let mut log = rpc_result(common, params);
    print!("{}", log["text"].as_str().unwrap_or_default());
    if has_flag(rest, "--follow") {
        use std::io::Write;
        while log["running"] == true {
            let _ = std::io::stdout().flush();
            std::thread::sleep(POLL);
            log = rpc_result(
                common,
                serde_json::json!({"kind": "check-log", "check_id": id, "after": log["end"]}),
            );
            print!("{}", log["text"].as_str().unwrap_or_default());
        }
    }
    println!();
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_naturally() {
        assert_eq!(human_ms(4_200), "4 s");
        assert_eq!(human_ms(120_000), "2 min");
        assert_eq!(human_ms(125_900), "2 min 5 s");
    }

    #[test]
    fn progress_lines_name_the_step_and_the_last_output() {
        let progress = serde_json::json!({
            "step": 1, "steps": 3, "command": "cargo test -p sambl-daemon",
            "elapsed_ms": 240_000, "step_elapsed_ms": 65_000,
            "last_line": "test checks_tests::a ... ok",
        });
        assert_eq!(
            step_line("check-7", &progress),
            "[check-7 2/3] cargo test -p sambl-daemon"
        );
        assert_eq!(
            heartbeat_line("check-7", &progress),
            "[check-7] still running: 2/3 for 1 min 5 s (4 min in); last line: test checks_tests::a ... ok"
        );
    }

    #[test]
    fn a_queued_check_names_who_holds_the_heavy_job_slot() {
        let queued = serde_json::json!({
            "id": "check-8", "status": "running",
            "waiting_for": "the heavy-job slot of this PC (max_heavy_jobs 1) is in use (check-7: stage 'Build' (stage-3) of plan \"Shop\" (run-2))",
        });
        assert_eq!(
            queued_line("check-8", &queued).unwrap(),
            "[check-8] queued: the heavy-job slot of this PC (max_heavy_jobs 1) is in use (check-7: stage 'Build' (stage-3) of plan \"Shop\" (run-2)). Checks take turns: a started check keeps its slot until its last command; this one starts by itself when a slot is free, and its time limit runs only while it runs."
        );
        let running = serde_json::json!({"id": "check-8", "status": "running"});
        assert_eq!(queued_line("check-8", &running), None);
    }

    #[test]
    fn a_check_of_light_commands_says_it_takes_no_slot_and_waits_only_for_memory() {
        let light = serde_json::json!({
            "id": "check-9", "status": "running",
            "no_slot": "its one command that runs is light ([sambl light]): it takes no heavy-job slot and only waits for memory",
            "waiting_for": "waiting: memory, 2.0 GiB free, 2.5 GiB needed (1.5 GiB commit floor + 1.0 GiB for a light check); it starts by itself once that is free",
        });
        assert_eq!(
            queued_line("check-9", &light).unwrap(),
            "[check-9] queued: waiting: memory, 2.0 GiB free, 2.5 GiB needed (1.5 GiB commit floor + 1.0 GiB for a light check); it starts by itself once that is free. Its time limit runs only while it runs."
        );
        assert_eq!(
            remote_lines(&light),
            ["light: its one command that runs is light ([sambl light]): it takes no heavy-job slot and only waits for memory"]
        );
        let held = serde_json::json!({
            "id": "check-8", "status": "running",
            "waiting_for": "waiting: memory, 3.0 GiB free, 6.0 GiB needed (2.0 GiB heavy floor + 4.0 GiB for a check); it starts by itself once that is free",
        });
        assert_eq!(
            queued_line("check-8", &held).unwrap(),
            "[check-8] queued: waiting: memory, 3.0 GiB free, 6.0 GiB needed (2.0 GiB heavy floor + 4.0 GiB for a check); it starts by itself once that is free. Its time limit runs only while it runs."
        );
        assert!(format_result(&serde_json::json!({
            "id": "check-9", "status": "pass", "duration_ms": 1000,
            "no_slot": "its one command that runs is light ([sambl light]): it takes no heavy-job slot and only waits for memory",
            "log_path": "x.log",
        }))
        .contains("\nlight: its one command that runs is light"));
    }

    #[test]
    fn a_check_waiting_for_the_check_host_says_why_and_since_when() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let waiting = serde_json::json!({
            "id": "check-9", "status": "running",
            "waiting_for": "the check host sambl@1.2.3.4 (sambl@1.2.3.4 cannot be reached (Connection timed out))",
            "host_wait": {
                "host": "sambl@1.2.3.4",
                "reason": "sambl@1.2.3.4 cannot be reached (Connection timed out)",
                "down_since": (now - 14 * 60_000 - 5_000).to_string(),
                "probe_every_secs": 120,
            },
        });
        assert_eq!(
            queued_line("check-9", &waiting).unwrap(),
            "[check-9] queued: waiting for the check host sambl@1.2.3.4: sambl@1.2.3.4 cannot be reached (Connection timed out), down for 14 min; probing it every 2 min. The host's fallback is wait: this check runs there once it answers, never on this PC, and its time limit runs only while it runs (sambl check cancel stops it)."
        );
    }

    #[test]
    fn results_list_every_step_and_the_tail_of_a_failure() {
        let check = serde_json::json!({
            "id": "check-3", "status": "fail", "duration_ms": 9000,
            "commands": [
                {"command": "git merge --no-ff abc", "dir": "C:/p", "kind": "merge"},
                {"command": "npm ci", "dir": "C:/p", "kind": "setup"},
                {"command": "cargo test", "dir": "C:/p"},
                {"command": "npm test", "dir": "C:/p"},
            ],
            "results": [
                {"index": 0, "status": "pass", "duration_ms": 10},
                {"index": 1, "status": "pass", "duration_ms": 2000},
                {"index": 2, "status": "fail", "duration_ms": 7000, "detail": "exited with code 101"},
            ],
            "skipped": ["`cargo test {test_filter}` (uses {test_filter}, which only a worker can fill in)"],
            "memory_limit_hit": "`node.exe` (pid 4) hit the check's 8.0 GiB memory cap",
            "last_lines": "thread panicked\nerror: test failed",
            "log_path": "C:/data/check-logs/check-3.log",
        });
        let text = format_result(&check);
        for line in [
            "check-3 fail after 9 s",
            "  merge: git merge --no-ff abc: pass in 0 s",
            "  setup: npm ci: pass in 2 s",
            "  cargo test: fail in 7 s, exited with code 101",
            "  npm test: not run",
            "  not run: `cargo test {test_filter}`",
            "Memory: `node.exe`",
            "  error: test failed",
            "Log: C:/data/check-logs/check-3.log",
        ] {
            assert!(text.contains(line), "missing {line:?} in {text}");
        }
        // A pass leaves the tail out.
        let passed = serde_json::json!({
            "id": "check-4", "status": "pass", "commands": [], "results": [],
            "last_lines": "noise", "log_path": "x.log",
        });
        assert!(!format_result(&passed).contains("noise"));
    }

    #[test]
    fn a_remote_check_names_its_host_the_fallback_and_each_steps_host() {
        let check = serde_json::json!({
            "id": "check-5", "status": "pass", "duration_ms": 5000,
            "commands": [
                {"command": "npm ci", "dir": "C:/p", "kind": "setup", "remote": true},
                {"command": "npm test", "dir": "C:/p", "remote": true},
                {"command": "node scripts/e2e.mjs", "dir": "C:/p"},
            ],
            "results": [
                {"index": 0, "status": "pass", "duration_ms": 1000, "host": "sambl@51.15.1.2"},
                {"index": 1, "status": "pass", "duration_ms": 3000, "host": "sambl@51.15.1.2"},
                {"index": 2, "status": "pass", "duration_ms": 1000},
            ],
            "remote": {"host": "sambl@51.15.1.2"},
            "log_path": "x.log",
        });
        let text = format_result(&check);
        for line in [
            "check-5 pass after 5 s\nhost: sambl@51.15.1.2\n",
            "  setup: npm ci: pass in 1 s on sambl@51.15.1.2\n",
            "  npm test: pass in 3 s on sambl@51.15.1.2\n",
            "  node scripts/e2e.mjs: pass in 1 s\n",
        ] {
            assert!(text.contains(line), "missing {line:?} in {text}");
        }
        assert!(!text.contains("ran here instead"), "{text}");
        let fell_back = serde_json::json!({"remote": {
            "host": "sambl@51.15.1.2",
            "fallback": "sambl@51.15.1.2 cannot be reached (timeout): ran here",
        }});
        assert_eq!(
            remote_lines(&fell_back),
            [
                "host: sambl@51.15.1.2",
                "ran here instead: sambl@51.15.1.2 cannot be reached (timeout): ran here",
            ]
        );
        let refused = serde_json::json!({"remote": {
            "host": "sambl@51.15.1.2",
            "fallback": "--where remote: `cargo test -- x` cannot run on the check host: it is on the workspace's local-only list; nothing ran",
        }});
        assert_eq!(
            remote_lines(&refused),
            [
                "host: sambl@51.15.1.2",
                "not run: --where remote: `cargo test -- x` cannot run on the check host: it is on the workspace's local-only list; nothing ran",
            ]
        );
        assert!(remote_lines(&serde_json::json!({"id": "check-6"})).is_empty());
    }

    #[test]
    fn where_takes_auto_local_or_remote() {
        assert_eq!(parse_where("auto"), Ok(None));
        assert_eq!(parse_where("local"), Ok(Some("local")));
        assert_eq!(parse_where("remote"), Ok(Some("remote")));
        assert_eq!(
            parse_where("there"),
            Err("bad --where 'there'; use auto, local or remote".to_string())
        );
    }

    #[test]
    fn repeated_commands_flags_keep_their_order() {
        let rest: Vec<String> = [
            "run",
            "--commands",
            "a b",
            "--level",
            "full",
            "--commands",
            "c",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        assert_eq!(all_values(&rest, "--commands"), ["a b", "c"]);
    }
}
